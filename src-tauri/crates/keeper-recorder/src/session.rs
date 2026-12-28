//! Pure recording session folder scaffolding, template path preview,
//! retitling, recovered-session scanning, and segment ledger helpers.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use chrono::FixedOffset;
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use keeper_core::error::RecordingError;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_core::vm::RecordingSummaryVm;
use keeper_core::vm::{IpcError, IpcErrorCode, RecordingPathPreviewVm};
use keeper_recordings::recording::path_template::{
    PathTemplate, RelativePath, RenderCtx, DEFAULT_TEMPLATE,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_recordings::recording::{
    outside, ManifestStatus, WalkBudget, RECOVERY_MAX_DEPTH, RECOVERY_MAX_FOLDERS,
    RECOVERY_MAX_VISITS,
};
use keeper_recordings::recording::{RecordingEvent, SegmentEntry, SessionManifest};

use crate::error::recording_core_error_to_ipc;
use crate::status::LiveFolderReservation;

/// How many collision ordinals one start will try before giving up.
///
/// The template decides where `{seq}` lands, so this is a bound on attempts, not
/// on a suffix: 64 sessions rendering to the same path inside the same minute is
/// not a collision any more, it is a loop somewhere, and failing with the path it
/// tried says more than spinning until the disk fills.
pub const SESSION_FOLDER_ATTEMPTS: u32 = 64;

/// The civil datetime + title a START renders against, at one ordinal.
///
/// Deliberately built from [`preview_render_ctx`]: the preview's promise is
/// "this is where a recording started now would land", and the only honest way
/// to keep that true is for both to be the same context with the same clock
/// read. Only `seq` differs — the preview shows ordinal 1 because that is the
/// common case, while a start walks upward as it discovers collisions.
///
/// Generic in the zone for [`preview_render_ctx`]'s reason: a start reads
/// `Local`, while Story 40.4's retitle renders a stamp's OWN offset.
pub fn start_render_ctx<Tz: TimeZone>(
    now: &DateTime<Tz>,
    title: Option<&str>,
    seq: u32,
) -> RenderCtx {
    RenderCtx {
        seq,
        ..preview_render_ctx(now, title)
    }
}

/// Join a rendered relative path onto the destination root.
///
/// Component by component, for the reason [`compose_path_preview`] does it that
/// way: a [`RelativePath`] is always `/`-separated, and pushing it whole would
/// leave those separators verbatim inside a Windows path.
pub fn session_folder_path(root: &Path, relative: &RelativePath) -> PathBuf {
    let mut folder = root.to_path_buf();
    for component in relative.components() {
        folder.push(component);
    }
    folder
}

/// What a start attempt created, so a failure can put the filesystem back.
///
/// A template may nest (`{yyyy}/…`), so a start can create directories that did
/// not exist before it — and a start that then fails must not leave them behind.
/// The unwind is deliberately narrow: deepest-first, `remove_dir` only (NEVER
/// `remove_dir_all` on a folder the user chose), and only the directories THIS
/// attempt created. A `2026/` that already held ten sessions is never a
/// candidate, and one that is not empty refuses to be removed by the syscall
/// itself rather than by a check that could race.
pub struct SessionScaffold {
    created: Vec<PathBuf>,
    committed: bool,
}

impl SessionScaffold {
    pub fn new() -> Self {
        Self {
            created: Vec::new(),
            committed: false,
        }
    }

    /// Record a directory this attempt brought into existence.
    pub fn created(&mut self, dir: PathBuf) {
        self.created.push(dir);
    }

    /// The session exists and is the caller's problem now — keep everything. What was
    /// made for it, in the order it was made.
    pub fn commit(&mut self) -> Vec<PathBuf> {
        self.committed = true;
        std::mem::take(&mut self.created)
    }
}

impl Default for SessionScaffold {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SessionScaffold {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for dir in self.created.iter().rev() {
            // Errors are the expected case for a directory another session
            // populated meanwhile, and there is nothing a failing start can do
            // about it beyond not making it worse.
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Bring a rendered path's PARENT directories into existence, registering only
/// the ones THIS attempt created with `scaffold`.
///
/// A nesting template's intermediate directories are created one at a time, so
/// the unwind knows exactly which ones this attempt brought into existence.
/// `create_dir` per component rather than `create_dir_all`: the latter cannot
/// tell "I made this" from "it was already here", and that difference is the
/// only thing the unwind may act on.
///
/// Shared by the start and Story 40.4's retitle, so a nesting template's
/// intermediates are created — and unwound — identically whichever one puts a
/// session there.
pub fn create_session_intermediates(
    root: &Path,
    relative: &RelativePath,
    scaffold: &mut SessionScaffold,
) -> Result<(), IpcError> {
    let mut parent = root.to_path_buf();
    let mut intermediates = relative.components().collect::<Vec<_>>();
    intermediates.pop();
    for component in intermediates {
        parent.push(component);
        match std::fs::create_dir(&parent) {
            Ok(()) => scaffold.created(parent.clone()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(session_path_error(relative, &err)),
        }
    }
    Ok(())
}

/// The refusal for a rendered path the filesystem would not take.
///
/// Names the rendered RELATIVE path, which is the half the user authored and can
/// fix; the absolute root is already on screen in the same card. Built here
/// rather than through [`RecordingError::ManifestIo`] because that type's
/// contract is to carry no path at all (`manifest_io`), and a pre-flight failure
/// that does not say which path it tried is the kind of error people file a
/// ticket about. Retriable: a full volume, a locked folder and a disconnected
/// disk all clear without the user changing a thing.
pub fn session_path_error(relative: &RelativePath, cause: &std::io::Error) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "the session folder \"{}\" could not be created under the destination: {cause}",
            relative.as_str()
        ),
        account_id: None,
        retriable: true,
    }
}

/// Create the session folder for one start, walking the template's ordinal.
///
/// The retry IS the template's `{seq}` (FR-128): the ordinal lands wherever the
/// template put it instead of always at the end of the name, and the leaf's
/// `create_dir` — not a prior `exists()` check — is what decides, so two starts
/// racing inside the same minute cannot both win the same folder.
///
/// `make` is what turns a chosen folder into a manifest. The real caller passes
/// [`SessionManifest::create_with_meta`]; taking it as a closure is what makes
/// the retry, the unwind and the exhaustion refusal testable without an
/// `AppState`, a sidecar or a clock.
///
/// Returns the manifest, its absolute folder, and the live-folder reservation —
/// which is taken BEFORE each candidate is created (Story 17.3) so the
/// orphan-recovery pass can never rewrite a manifest this start is about to own,
/// and dropped again when an ordinal turns out to be taken.
pub fn create_session_folder<F>(
    reserved: &Arc<Mutex<HashSet<PathBuf>>>,
    root: &Path,
    template: &PathTemplate,
    now: &DateTime<Local>,
    title: Option<&str>,
    mut make: F,
) -> Result<(SessionManifest, PathBuf, LiveFolderReservation), IpcError>
where
    F: FnMut(PathBuf) -> Result<SessionManifest, RecordingError>,
{
    let mut last_relative: Option<RelativePath> = None;
    for seq in 1..=SESSION_FOLDER_ATTEMPTS {
        let relative = template.render(&start_render_ctx(now, title, seq));
        let folder = session_folder_path(root, &relative);
        let mut scaffold = SessionScaffold::new();
        create_session_intermediates(root, &relative, &mut scaffold)?;
        let mut reservation = LiveFolderReservation::reserve(reserved, folder.clone());
        match make(folder.clone()) {
            Ok(manifest) => {
                reservation.made_above = scaffold.commit();
                return Ok((manifest, folder, reservation));
            }
            // That ordinal is taken. Drop the reservation, let the scaffold
            // remove only the directories this attempt created, and render the
            // next one.
            Err(RecordingError::SessionFolderExists) => {
                drop(reservation);
                last_relative = Some(relative);
            }
            Err(err) => {
                // The leaf may exist with nothing usable in it; the scaffold
                // takes it out along with the parents this attempt made, so a
                // failed start leaves the destination as it found it.
                scaffold.created(folder);
                return Err(recording_core_error_to_ipc(err.into()));
            }
        }
    }
    // Every ordinal was taken. Name the last path tried: with 64 siblings in
    // place the template itself is the problem, and the user can only see that
    // if the refusal says what it rendered.
    let relative = last_relative
        .unwrap_or_else(|| template.render(&start_render_ctx(now, title, SESSION_FOLDER_ATTEMPTS)));
    Err(IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "the session folder \"{}\" already exists, and so did every alternative up to {}",
            relative.as_str(),
            SESSION_FOLDER_ATTEMPTS
        ),
        account_id: None,
        retriable: false,
    })
}

/// The typed refusal for a retitle of a session whose folder is claimed by
/// something else (Story 40.4).
///
/// **Why one message for two states.** The reservation set holds paths, not
/// reasons, so a claim it refuses is either a live recording or another retitle
/// of the same session already in flight — and the shell cannot tell which
/// without a second registry that would have to be kept in step with this one.
/// Rather than mint a second wire code for a state the surface would treat
/// identically, the sentence is worded to be TRUE in both: "stop the recording
/// first" is a lie to the second retitler, and there is nothing for them to
/// stop.
///
/// Typed rather than `Internal`, because the surface has something useful to say
/// and "internal error" would send the user looking for a fault instead. Not
/// retriable: while a recording runs nothing clears, and the driver and the
/// sidecar hold absolute paths into that folder, so moving it underneath them
/// would break the very session the user is recording.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn recording_session_live_error() -> IpcError {
    IpcError {
        code: IpcErrorCode::RecordingSessionLive,
        message: "this session's folder is busy — it is still recording, or it is already being renamed; finish that before renaming it".to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// The refusal for a retitle whose manifest rewrite failed AND whose folder
/// could not be moved back (Story 40.4).
///
/// Distinct from the manifest-write error it replaces because the two describe
/// different worlds. "The manifest could not be written" implies the session is
/// still where the caller left it; on this path it is not — the rename landed,
/// the rewrite did not, and the move back failed too. The card repaints from the
/// path it asked about, so an error that does not name the new one leaves it
/// painting a folder that no longer exists and a Reveal that cannot resolve.
/// Names the ABSOLUTE location, because that is the only thing the user can act
/// on. Retriable: the folder is intact at the new path, and a retitle aimed
/// there rewrites the manifest as soon as whatever blocked the write clears.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn retitle_stranded_error(destination: &Path, cause: &IpcError) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "the session folder was moved to \"{}\", but its manifest could not be rewritten there and it could not be moved back: {}",
            destination.display(),
            cause.message
        ),
        account_id: None,
        retriable: true,
    }
}

/// The instant a retitle re-renders against: the session's OWN start, in the
/// offset that start was written in.
///
/// Never the clock. A session recorded last Tuesday must not migrate into this
/// week's folder because it was renamed today, so the only honest input is the
/// `started_at` stamp `recording_start` wrote (RFC 3339 with its offset, Story
/// 21.5) — and it is returned as the `FixedOffset` it carries, NOT converted to
/// the machine's current zone. The offset in the stamp is the one the machine
/// was in when it named the folder, so reading the six civil fields off it
/// reproduces exactly the numbers the start rendered from. Converting to `Local`
/// first would re-render a session stamped `2026-01-01T00:30:00+02:00` as
/// `2025-12-31 2230` on a machine that has since moved zones — a different YEAR
/// folder, and a retitle that no longer agrees with a fresh start about where
/// the session belongs.
///
/// A manifest that predates that stamp has no start at all. The folder's own
/// modification time is the closest honest answer, and taking it is LOGGED: a
/// session that lands in a surprising month must have a reason on record, and a
/// silent fall back to `now` would be exactly the migration this function
/// exists to prevent. There is no stored offset for that case, so the local one
/// is the only reading available.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn session_start_instant(
    manifest: &SessionManifest,
    folder: &Path,
) -> Result<DateTime<FixedOffset>, IpcError> {
    match manifest.started_at.as_deref() {
        Some(stamp) => match DateTime::parse_from_rfc3339(stamp) {
            Ok(started_at) => return Ok(started_at),
            // A stamp that does not parse is a corrupt manifest, not an old one,
            // so it is `warn` where an absent stamp is `debug`.
            Err(error) => tracing::warn!(
                %error,
                "retitle: the manifest's start stamp does not parse; falling back to the folder's modification time"
            ),
        },
        None => tracing::debug!(
            "retitle: the manifest carries no start stamp; falling back to the folder's modification time"
        ),
    }
    let modified = folder
        .metadata()
        .and_then(|metadata| metadata.modified())
        .map_err(|error| IpcError {
            code: IpcErrorCode::Internal,
            message: format!("the session's start time could not be determined: {error}"),
            account_id: None,
            retriable: true,
        })?;
    Ok(DateTime::<Local>::from(modified).fixed_offset())
}

/// Point a manifest at the folder it now lives in, with its new title.
///
/// The order is load-bearing: [`SessionManifest::write`] targets the manifest's
/// own folder, so the rebind has to happen before the write or the retitled
/// manifest lands back in the folder the session just left. `retitle` trims and
/// treats blank as cleared, which is the same rule [`preview_render_ctx`]
/// applies to the title it renders from — so the stored title and the folder
/// that title named can never disagree.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn rewrite_retitled_manifest(
    manifest: &mut SessionManifest,
    destination: &Path,
    title: Option<&str>,
) -> Result<(), IpcError> {
    manifest.retitle(title.map(str::to_owned));
    manifest.rebind_folder(destination.to_path_buf());
    manifest
        .write()
        .map_err(|err| recording_core_error_to_ipc(err.into()))
}

/// Whether two paths name the SAME directory on disk, not merely the same
/// bytes.
///
/// Story 40.4's in-place branch turns on "the render landed where the session
/// already is", and a byte comparison answers that question wrong on a
/// case-insensitive volume: `…1432 Standup` and `…1432 standup` are unequal
/// `PathBuf`s and the SAME directory on APFS, so a case-only retitle would skip
/// the in-place branch, collide with itself on `create_dir` and take a
/// permanent ` (2)` suffix. `canonicalize` resolves each component through the
/// filesystem, which is what corrects the case (and any symlink) on the
/// platforms that fold it. A destination that does not exist yet cannot
/// canonicalize — the normal case — and is correctly not the source.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn is_same_directory(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Move a finished session to where the CURRENT template renders its new title,
/// and leave its identity where it is (Story 40.4).
///
/// The whole retitle decision, with no `AppState`, no sidecar and no clock in
/// it, so every row of the story's matrix is a test over a temp root.
///
/// The naming is [`create_session_folder`]'s, deliberately: the same effective
/// template, the same [`start_render_ctx`], the same ordinal walk and the same
/// [`SessionScaffold`] unwind. Only the instant (the session's own start, not
/// `now`) and the title differ, which is what makes a retitle and a fresh start
/// of the same session agree on where it belongs.
///
/// Returns the rewritten manifest and its new absolute folder — the same folder
/// when the render lands on the one the session already occupies.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn retitle_session_folder(
    reserved: &Arc<Mutex<HashSet<PathBuf>>>,
    root: &Path,
    template: &PathTemplate,
    folder: &Path,
    title: Option<&str>,
) -> Result<(SessionManifest, PathBuf), IpcError> {
    // Claim the folder in the live set, and let the CLAIM be the live check:
    // `reserve` reports whether THIS guard inserted the entry, so a folder a
    // live (or starting) session — or another retitle of the same session —
    // already holds is refused as one indivisible compare-and-set instead of a
    // `contains` that a start could win the instant after it read `false`. A
    // claim is held for the whole move (repointed onto the destination at the
    // rename, never released across it), which also keeps the orphan-recovery
    // pass from reconciling and rewriting this manifest from under the rename.
    let mut claim = LiveFolderReservation::reserve(reserved, folder.to_path_buf());
    if !claim.owned {
        return Err(recording_session_live_error());
    }
    // A folder whose manifest does not load is not a session, and a retitle is
    // the wrong tool for whatever it is: the manifest is both the thing being
    // rewritten and the only place the start instant and the identity live.
    let mut manifest =
        SessionManifest::load(folder).map_err(|err| recording_core_error_to_ipc(err.into()))?;
    let started_at = session_start_instant(&manifest, folder)?;
    let mut last_relative: Option<RelativePath> = None;
    for seq in 1..=SESSION_FOLDER_ATTEMPTS {
        let relative = template.render(&start_render_ctx(&started_at, title, seq));
        let destination = session_folder_path(root, &relative);
        // The render landed on the folder the session already occupies — a
        // template with no title in it, a title that slugs to the same thing,
        // the same title again, or a case-only change on a volume that folds
        // case. There is nothing to move, and `create_dir` here would only
        // report a collision against the session itself. The manifest is
        // rebound to `folder`, not to the render: on a folding volume the two
        // differ in case and only `folder` is the name the directory actually
        // has, so the `session` label cannot drift away from the disk.
        if destination == folder || is_same_directory(&destination, folder) {
            rewrite_retitled_manifest(&mut manifest, folder, title)?;
            return Ok((manifest, folder.to_path_buf()));
        }
        let mut scaffold = SessionScaffold::new();
        create_session_intermediates(root, &relative, &mut scaffold)?;
        match std::fs::create_dir(&destination) {
            // The leaf is registered with the scaffold even though the move is
            // about to fill it: `remove_dir` refuses a non-empty directory, so an
            // unwind can never take the session with it, and every failure below
            // therefore leaves the destination exactly as this attempt found it.
            Ok(()) => scaffold.created(destination.clone()),
            // That ordinal is taken. `create_dir` — never a prior `exists()` —
            // is what decided, so two retitles racing for one name cannot both
            // win it; the loser walks to the next ordinal.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_relative = Some(relative);
                continue;
            }
            Err(err) => return Err(session_path_error(&relative, &err)),
        }
        // The `create_dir` above is the arbiter — it is what serialises two
        // retitles racing for one name, and it is a syscall rather than a check
        // so neither can win it twice. `remove_dir` here is a separate concern:
        // POSIX `rename(2)` replaces an empty directory, but Windows
        // `MoveFileExW` refuses `MOVEFILE_REPLACE_EXISTING` for a directory at
        // all, so the target has to NOT exist when the rename runs. Taking the
        // claim first and dropping it only once this attempt is committed to the
        // rename on the next line is what keeps the arbitration while making the
        // move portable.
        if let Err(err) = std::fs::remove_dir(&destination) {
            return Err(session_path_error(&relative, &err));
        }
        // The rename is what keeps the media untouched: one directory entry
        // moves, no byte of the session is read or copied.
        if let Err(err) = std::fs::rename(folder, &destination) {
            // The leaf is gone again, so the scaffold's `remove_dir` would only
            // fail on it; the intermediates this attempt made still unwind.
            return Err(session_path_error(&relative, &err));
        }
        // The source is vacated. A claim left pointing at it would un-reserve a
        // start that reoccupies the name the moment this guard drops, so the
        // claim moves onto the destination as one locked step — the session is
        // reserved on both sides of the rename and unreserved on neither.
        claim.repoint(destination.clone());
        if let Err(error) = rewrite_retitled_manifest(&mut manifest, &destination, title) {
            // The session is at the new path with its old manifest inside it. Put
            // it back, so a refused retitle is a retitle that did not happen
            // rather than a folder whose name and manifest disagree. The scaffold
            // then takes out the (now empty again) leaf and the intermediates.
            match std::fs::rename(&destination, folder) {
                Ok(()) => claim.repoint(folder.to_path_buf()),
                // The move happened and cannot be undone: the session is
                // somewhere the caller was never told about. Saying "the
                // manifest could not be written" here would be a true sentence
                // about a false world — the card would keep painting the old
                // folder, which no longer exists.
                Err(unwind) => {
                    tracing::error!(
                        %unwind,
                        destination = %destination.display(),
                        "retitle: the manifest write failed and the folder could not be moved back"
                    );
                    scaffold.commit();
                    return Err(retitle_stranded_error(&destination, &error));
                }
            }
            return Err(error);
        }
        scaffold.commit();
        return Ok((manifest, destination));
    }
    // Every ordinal was taken. Name the last path tried, exactly as a start
    // does: with 64 siblings in place the template is the problem, and the user
    // can only see that if the refusal says what it rendered.
    let relative = last_relative.unwrap_or_else(|| {
        template.render(&start_render_ctx(
            &started_at,
            title,
            SESSION_FOLDER_ATTEMPTS,
        ))
    });
    Err(IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "the session folder \"{}\" already exists, and so did every alternative up to {}",
            relative.as_str(),
            SESSION_FOLDER_ATTEMPTS
        ),
        account_id: None,
        retriable: false,
    })
}

/// This session's seed segment name and the media extension whose LFS rule
/// covers it (Story 21.3 + 41.5, FR-137).
///
/// One function, because the two must agree: the sidecar numbers its rotations
/// from the name it is seeded with, so the extension every segment of this
/// session carries is that name's — and a rule written for any other extension
/// would cover nothing that exists.
pub fn session_media_seed(
    audio_only: bool,
    audio_extension: &'static str,
) -> (String, &'static str) {
    if audio_only {
        (format!("audio-0000.{audio_extension}"), audio_extension)
    } else {
        ("screen-0000.mov".to_owned(), "mov")
    }
}

/// The ledger line one sidecar event produces, if it produces one (Story 17.2).
///
/// Read BEFORE the event is applied, because `apply` consumes it. The basename
/// comes from the sidecar-reported path (synthesized from the track and the index
/// when absent — a `track:"camera"` line without a path must never fabricate a
/// `screen-####` name, Story 20.1); `bytes`/`track` degrade to 0/`"screen"`. This
/// is only the LIVE view — the terminal reconcile rebuilds the list
/// authoritatively from disk.
pub fn segment_ledger_entry(event: &RecordingEvent) -> Option<SegmentEntry> {
    let RecordingEvent::SegmentClosed {
        index,
        path,
        bytes,
        track,
        pts_start,
        pts_end,
    } = event
    else {
        return None;
    };
    Some(SegmentEntry {
        index: *index,
        file: path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let stem = if track.as_deref() == Some("camera") {
                    "camera"
                } else {
                    "screen"
                };
                format!("{stem}-{index:04}.mp4")
            }),
        bytes: bytes.unwrap_or(0),
        track: track.clone().unwrap_or_else(|| "screen".to_owned()),
        // Story 17.4 (NFR-22): the host-clock PTS bounds exist only in this
        // event — the terminal disk reconcile preserves them by index (they
        // cannot be re-read from the rebased segment files).
        pts_start: *pts_start,
        pts_end: *pts_end,
    })
}

/// Map a loaded [`SessionManifest`] to the read-only [`RecordingSummaryVm`] the
/// completion / recovery cards render (Story 20.3): the session folder path plus
/// the manifest-authoritative screen-segment count and total on-disk bytes.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn manifest_summary(folder: &Path, manifest: &SessionManifest) -> RecordingSummaryVm {
    RecordingSummaryVm {
        session_folder: folder.to_string_lossy().into_owned(),
        screen_segment_count: manifest.screen_segment_count(),
        total_bytes: manifest.total_bytes(),
        // Story 21.5: surface the user title (when set) to the completion card
        // and the recovery notice.
        title: manifest.meta.as_ref().and_then(|m| m.title.clone()),
        microphone_silent_seconds: manifest.microphone_silent_seconds,
    }
}

/// The sort key, and the acknowledgement key of a pre-40.3 session, for a
/// recovered session: `folder`'s path relative to the destination `root`,
/// `/`-joined the way a rendered [`RelativePath`] writes one, so the key reads
/// identically on every platform. `None` when `folder` is not under `root`,
/// when it IS `root`, when a component is not UTF-8, or when a component is
/// anything but a plain name — none of which can name a session the scan
/// produced.
///
/// **Why relative, not the basename** (Story 40.3): the default template nests,
/// so `<root>/2026/x` and `<root>/2027/x` share a basename and a basename key
/// would make them one entry — acknowledging either would silently suppress the
/// other. **Why this stays backward compatible**: a flat session's root-relative
/// path IS its basename, so every acknowledgement entry written before this
/// story keeps matching exactly the session it was written for.
///
/// **Why `..` is refused** (Story 40.4): `strip_prefix` is lexical and
/// `Path::components` preserves `ParentDir`, so `<root>/../../elsewhere/thing`
/// strips to a non-empty relative path and would pass a containment check built
/// on "is this `Some`". 40.4 is the first caller that acts DESTRUCTIVELY on the
/// answer — it renames the folder it was handed into the recordings root — and
/// "a retitle moves a session within its root, never between roots" cannot be
/// enforced by a guard three dots defeat. Requiring every component to be
/// `Normal` also drops a `.`, which would otherwise key the same session two
/// ways.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn session_relative_key(root: &Path, folder: &Path) -> Option<String> {
    let relative = folder.strip_prefix(root).ok()?;
    let mut key = String::new();
    for component in relative.components() {
        let std::path::Component::Normal(component) = component else {
            return None;
        };
        let component = component.to_str()?;
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(component);
    }
    (!key.is_empty()).then_some(key)
}

/// The persisted acknowledgement key for a session whose manifest LOADED: its
/// immutable `meta.sessionId` when it has one (Story 40.3), else its
/// root-relative path.
///
/// **Why the id wins.** 40.3 mints the identity precisely because the folder
/// path stopped being stable: 40.4 retitles a session by MOVING its folder, and
/// a user can drag one into another subfolder today. A path-keyed dismissal is
/// orphaned by either — the card comes back with nothing to explain it. The id
/// is written once and never edited, so a dismissal keyed on it survives every
/// move within the destination root.
///
/// **Why the path is still the fallback, not a migration.** A session recorded
/// before this story has no `sessionId` at all, and a flat pre-40.3 session's
/// root-relative path IS its basename — so those sessions keep the exact key
/// the seen-set already holds for them, and every entry written before 40.3
/// keeps suppressing exactly what it was written for.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn session_acknowledgement_key<'a>(
    relative: &'a str,
    manifest: &'a SessionManifest,
) -> &'a str {
    manifest
        .meta
        .as_ref()
        .and_then(|meta| meta.session_id.as_deref())
        .unwrap_or(relative)
}

/// The pure, best-effort recovery scan behind [`recovered_sessions_list`] (Story
/// 20.3; nested since Story 40.3): walk the DESCENDANTS of `base`, keep every
/// folder whose `manifest.json` loads as `status == Recovered` and whose
/// [`session_acknowledgement_key`] is not in `acknowledged`, map each to a
/// [`RecordingSummaryVm`], and return them sorted by root-relative path
/// ([`session_relative_key`]) — a `/`-joined string, so the order is the same on
/// every platform instead of following `read_dir`. Total and best-effort: a
/// missing/unreadable `base` is `[]`, and any per-entry failure is logged and
/// skipped, never aborting the scan. Extracted from the command so it is
/// unit-testable over a temp dir without an `AppState`/registry.
///
/// **Why a walk.** Story 40.3 made `recording_start` render the path template,
/// whose default nests a session under `{yyyy}/`; a scan of `base`'s immediate
/// children would surface nothing at all after a crash. The guards are
/// `keeper_recordings::recording::recover_orphaned_sessions`'s:
/// - depth is counted in components below `base` (an immediate child is 1) and
///   capped at [`RECOVERY_MAX_DEPTH`]: a directory at the cap is still a
///   candidate, but nothing below it is ever read;
/// - the whole walk is capped at [`RECOVERY_MAX_VISITS`] directories that are no
///   recording, and at [`RECOVERY_MAX_FOLDERS`] in all, so a root that is wide
///   rather than deep is bounded too;
/// - `DirEntry::file_type` decides — never `is_dir()`/metadata — so a symlink is
///   skipped rather than followed out of the destination tree;
/// - a name starting with `.` is skipped whole (`.Trash` and friends: never a
///   session, never worth descending);
/// - a directory whose `manifest.json` LOADS is the session: it is evaluated and
///   never descended into, so a stray manifest inside a session cannot produce a
///   second card. A `manifest.json` that does not load marks nothing — the
///   directory is descended into as usual, so one unparseable file dropped in an
///   intermediate folder cannot hide every session beneath it. A finished
///   recording from elsewhere is not descended into either.
///
/// **What the two walks actually share** is the constants above and what counts
/// against them ([`WalkBudget`]), imported
/// from `keeper_core::recording` so the pass that MARKS a session `recovered`
/// and this scan that SURFACES it can never disagree about how far they reach.
/// The CODE is still duplicated, deliberately: the core's walk mutates
/// (reconcile + rewrite, gated on an `is_active` predicate) and yields folders,
/// this one is read-only, filters on the seen-set and yields view models, and
/// the only common shape left — "list the candidate directories" — would be a
/// new public core symbol carrying no behaviour. So the guards are spelled out
/// here and checkable against the list above.
///
/// One guard genuinely diverges, and only one: this walk skips a directory whose
/// name is not UTF-8, because its seen-set key must be a `String` and a card
/// whose dismissal could never be stored is worse than no card. The core walk
/// has no such gate — it recovers such a folder happily.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn scan_recovered_sessions(base: &Path, acknowledged: &[String]) -> Vec<RecordingSummaryVm> {
    scan_recovered_sessions_within(base, acknowledged, RECOVERY_MAX_VISITS)
}

/// [`scan_recovered_sessions`] with its visit budget as an argument, so the
/// budget's own behaviour is provable against a tree of a dozen directories
/// rather than one of [`RECOVERY_MAX_VISITS`] — the same split
/// `keeper_recordings::recording::recover_orphaned_sessions` makes. Every shipping
/// caller goes through the entry point above, which passes the real budget.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn scan_recovered_sessions_within(
    base: &Path,
    acknowledged: &[String],
    max_visits: usize,
) -> Vec<RecordingSummaryVm> {
    // Iterative, over an explicit stack: the root is user-chosen, so how deep a
    // recursive walk would go is not a question worth having (the caps bound the
    // work either way). Each entry is a directory and its own depth below
    // `base`, which is 0.
    let mut pending: Vec<(PathBuf, usize)> = vec![(base.to_path_buf(), 0)];
    // Keyed by the root-relative path, so the result is ordered by that key
    // (deterministic across `read_dir` orders and platforms — nesting sorts by
    // parent then leaf) without a second sort pass. The key is unique by
    // construction: a walk visits each folder once. This is the SORT key only —
    // the acknowledgement key is `session_acknowledgement_key`, which prefers
    // the session id and is therefore not ordered by location.
    let mut found: BTreeMap<String, RecordingSummaryVm> = BTreeMap::new();
    // Depth bounds a deep root; this bounds a wide one — the two guards are
    // independent, and a Photos library trips only this one.
    let mut budget = WalkBudget::new(max_visits);
    'walk: while let Some((directory, depth)) = pending.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            // A missing base is "no recordings yet"; a missing subdirectory
            // vanished mid-walk. Neither deserves a warning.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(%error, "recovered-sessions scan: could not read a directory; skipping it");
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "recovered-sessions scan: skipping unreadable dir entry");
                    continue;
                }
            };
            // A `DirEntry` file type does not follow symlinks: a symlinked entry
            // can point outside the destination tree, which the recovery pass
            // refuses to rewrite — so this scan refuses to surface it.
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    tracing::warn!(%error, "recovered-sessions scan: skipping entry with no file type");
                    continue;
                }
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let file_name = entry.file_name();
            // A name the seen-set could not hold is a name this scan cannot
            // acknowledge — skip the subtree rather than surface a card whose
            // dismissal would never stick.
            let Some(name) = file_name.to_str() else {
                tracing::debug!("recovered-sessions scan: skipping a non-UTF-8 directory name");
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if !budget.folder() {
                tracing::warn!(
                    budget = RECOVERY_MAX_FOLDERS,
                    found = found.len(),
                    "recovered-sessions scan: stopping the walk at its folder ceiling; listing what was found so far"
                );
                break 'walk;
            }
            let folder = entry.path();
            // A `manifest.json` only NOMINATES a session; the load decides. A
            // manifest that LOADS is the session — evaluated here, never walked
            // — and one that does not marks nothing, so the directory is walked
            // like any other. Treating the probe as the answer made a stray file
            // a lid: every real session beneath it stayed invisible.
            if folder.join("manifest.json").is_file() {
                match SessionManifest::load(&folder) {
                    Ok(manifest) => {
                        if let Some(relative) = session_relative_key(base, &folder) {
                            let key = session_acknowledgement_key(&relative, &manifest);
                            if manifest.status == ManifestStatus::Recovered
                                && !acknowledged.iter().any(|entry| entry == key)
                            {
                                found.insert(relative, manifest_summary(&folder, &manifest));
                            }
                        }
                        continue;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "recovered-sessions scan: manifest did not load; walking the directory instead of treating it as a session");
                    }
                }
            } else if matches!(outside::read(&folder), Ok(Some(_))) {
                // Finished elsewhere: it was never this computer's to recover.
                continue;
            }
            // Not a recording, so it spends the budget. Tripping it truncates
            // the scan rather than failing it — the cards already found still
            // surface, and the warn names the budget so the log says which
            // number to raise.
            if !budget.visit() {
                tracing::warn!(
                    budget = max_visits,
                    found = found.len(),
                    "recovered-sessions scan: stopping the walk at its visit budget; listing what was found so far"
                );
                break 'walk;
            }
            // Descend, unless its children would sit past the depth cap.
            if depth + 1 < RECOVERY_MAX_DEPTH {
                pending.push((folder, depth + 1));
            }
        }
    }
    found.into_values().collect()
}

/// Probe whether the destination folder is actually writable (Story 19.5) with
/// a real probe-file write+remove — more reliable than metadata permissions on
/// macOS (ACLs, read-only volumes, sandboxing). The probe name is unique per
/// attempt (pid + nanos) so a crash mid-probe cannot leave a recognizable stray
/// file, and no two probes ever collide. Best-effort cleanup.
pub fn destination_writable(directory: &Path) -> bool {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe = directory.join(format!(
        ".keeper-write-probe-{}-{nanos}",
        std::process::id()
    ));
    let writable = std::fs::write(&probe, b"keeper").is_ok();
    let _ = std::fs::remove_file(&probe);
    writable
}

/// The civil datetime + title the preview renders against.
///
/// `seq: 1` — the ordinal is 1-based and 1 adds nothing, so the preview shows
/// the folder the FIRST recording of this minute gets, which is the one the
/// user is about to make. Showing a collision suffix for a collision that has
/// not happened would be a lie about the common case.
///
/// A blank title is `None`, not `Some("")`: the two render identically today,
/// but `None` is what the untitled case actually is, and it is what
/// `recording_start` passes.
///
/// Generic in the timezone, because the six civil numbers are read off whatever
/// zone the `DateTime` already carries. The preview and the start pass a
/// `Local` clock read; Story 40.4's retitle passes the `FixedOffset` its own
/// `startedAt` stamp was written in, so a session re-renders the civil fields
/// the machine saw AT THE START rather than the ones the machine's current zone
/// maps that instant to.
pub fn preview_render_ctx<Tz: TimeZone>(now: &DateTime<Tz>, title: Option<&str>) -> RenderCtx {
    RenderCtx {
        year: now.year(),
        month: now.month(),
        day: now.day(),
        hour: now.hour(),
        minute: now.minute(),
        second: now.second(),
        title: title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
        seq: 1,
    }
}

/// Compose the preview from a destination root, a raw template and a context.
///
/// Pure — no clock, no registry, no filesystem — so every row of the story's
/// matrix is a unit test with no tempdir behind it.
///
/// Blank in, default out: an emptied field previews [`DEFAULT_TEMPLATE`],
/// because that is exactly what saving an emptied field stores. The rule lives
/// here rather than in the frontend so there is one definition of it, and the
/// preview can never promise something the save would not do.
///
/// The absolute path is built component by component rather than by joining the
/// rendered string: a `RelativePath` is always `/`-separated, and pushing it
/// whole would leave those separators verbatim inside a Windows path.
pub fn compose_path_preview(
    root: &Path,
    template: &str,
    ctx: &RenderCtx,
) -> RecordingPathPreviewVm {
    let source = if template.trim().is_empty() {
        DEFAULT_TEMPLATE
    } else {
        template
    };
    match PathTemplate::parse(source) {
        Ok(parsed) => {
            let relative = parsed.render(ctx);
            let mut absolute = root.to_path_buf();
            for component in relative.components() {
                absolute.push(component);
            }
            RecordingPathPreviewVm {
                relative_path: Some(relative.as_str().to_owned()),
                absolute_path: Some(absolute.to_string_lossy().into_owned()),
                problem: None,
            }
        }
        // Both paths stay `None`: a preview that showed a path beside the reason
        // it cannot be used would be inviting the user to believe the path.
        Err(reason) => RecordingPathPreviewVm {
            relative_path: None,
            absolute_path: None,
            problem: Some(reason.to_string()),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::error::plain_lock;
    use keeper_recordings::recording::{CaptureTarget, SessionDevices};
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    use std::time::SystemTime;

    // --- recovered-sessions scan (Story 20.3) -------------------------------

    /// A unique, empty scratch dir under the OS temp root for a scan test.
    pub(crate) fn scan_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("keeper-scan-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scan temp dir");
        dir
    }

    /// Write a session folder under `base` with a manifest of the given `status`
    /// and one 100-byte `screen-0000.mov` reconciled into the ledger.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn write_session(base: &Path, name: &str, status: ManifestStatus) -> PathBuf {
        let folder = base.join(name);
        let mut manifest = SessionManifest::create(
            folder.clone(),
            CaptureTarget::display(None),
            SessionDevices {
                system_audio: true,
                microphone: false,
                camera: false,
            },
        )
        .expect("create session folder + manifest");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 100]).expect("segment");
        manifest.reconcile_from_dir().expect("reconcile");
        manifest.status = status;
        manifest.write().expect("write manifest");
        folder
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_lists_recovered_excludes_acknowledged_and_non_recovered() {
        let base = scan_temp_dir("list");
        write_session(&base, "keeper-rec recovered-a", ManifestStatus::Recovered);
        write_session(&base, "keeper-rec recovered-b", ManifestStatus::Recovered);
        // A clean finalize is a terminal but NOT a recovery — never surfaced.
        write_session(&base, "keeper-rec finalized", ManifestStatus::Finalized);
        // A still-recording (or non-session) folder is likewise excluded.
        write_session(&base, "keeper-rec live", ManifestStatus::Recording);
        // A folder with no manifest is silently skipped (best-effort).
        std::fs::create_dir_all(base.join("keeper-rec stray")).expect("stray");

        // Nothing acknowledged yet: both recovered sessions surface, sorted.
        let listed = scan_recovered_sessions(&base, &[]);
        let names: Vec<_> = listed
            .iter()
            .map(|s| s.session_folder.rsplit('/').next().unwrap_or("").to_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "keeper-rec recovered-a".to_owned(),
                "keeper-rec recovered-b".to_owned()
            ]
        );
        // Summary figures come from the manifest: 1 screen segment, 100 bytes.
        assert_eq!(listed[0].screen_segment_count, 1);
        assert_eq!(listed[0].total_bytes, 100);

        // Acknowledging one basename excludes exactly it on the next scan.
        let acked = vec!["keeper-rec recovered-a".to_owned()];
        let after = scan_recovered_sessions(&base, &acked);
        assert_eq!(after.len(), 1);
        assert!(after[0].session_folder.ends_with("keeper-rec recovered-b"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_missing_destination_dir_is_empty() {
        let base = scan_temp_dir("missing");
        let missing = base.join("does-not-exist");
        assert!(scan_recovered_sessions(&missing, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- Story 40.3: the template nests, so the scan walks and keys relative --

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_lists_a_nested_recovered_session() {
        // The default template puts a session under `{yyyy}/`, so it is no
        // longer an immediate child of the destination root.
        let base = scan_temp_dir("nested");
        let year = base.join("2026");
        std::fs::create_dir_all(&year).expect("year dir");
        let folder = write_session(&year, "keeper-rec x", ManifestStatus::Recovered);

        let listed = scan_recovered_sessions(&base, &[]);
        assert_eq!(listed.len(), 1, "a nested recovered session must surface");
        assert_eq!(
            listed[0].session_folder,
            folder.to_string_lossy().into_owned()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_acknowledgement_is_keyed_on_the_root_relative_path() {
        // Two sessions share a leaf under different years: a basename key would
        // make them one entry, so dismissing either would swallow both.
        let base = scan_temp_dir("relative-key");
        let first_year = base.join("2026");
        let second_year = base.join("2027");
        std::fs::create_dir_all(&first_year).expect("2026");
        std::fs::create_dir_all(&second_year).expect("2027");
        let first = write_session(&first_year, "keeper-rec x", ManifestStatus::Recovered);
        let second = write_session(&second_year, "keeper-rec x", ManifestStatus::Recovered);
        assert_eq!(scan_recovered_sessions(&base, &[]).len(), 2);

        // Exactly what `recovered_session_acknowledge` would latch for `first`.
        let key = session_relative_key(&base, &first).expect("relative key");
        assert_eq!(key, "2026/keeper-rec x");

        let after = scan_recovered_sessions(&base, &[key]);
        assert_eq!(
            after.len(),
            1,
            "only the acknowledged session is suppressed"
        );
        assert_eq!(
            after[0].session_folder,
            second.to_string_lossy().into_owned()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_honours_a_pre_nesting_basename_acknowledgement() {
        // Backward compatibility: every entry written before Story 40.3 is a
        // bare basename. A flat session's root-relative path IS its basename,
        // so the old entry still suppresses exactly what it was written for.
        let base = scan_temp_dir("legacy-ack");
        write_session(&base, "keeper-rec flat", ManifestStatus::Recovered);
        write_session(&base, "keeper-rec other", ManifestStatus::Recovered);

        let legacy = vec!["keeper-rec flat".to_owned()];
        let after = scan_recovered_sessions(&base, &legacy);
        assert_eq!(after.len(), 1);
        assert!(after[0].session_folder.ends_with("keeper-rec other"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_ignores_dot_dirs_and_manifest_less_strays() {
        let base = scan_temp_dir("strays");
        // `.Trash` is the OS's, not the destination's: never descended into,
        // so a deleted session cannot come back as a card.
        let trashed = base.join(".Trash");
        std::fs::create_dir_all(&trashed).expect(".Trash");
        write_session(&trashed, "keeper-rec deleted", ManifestStatus::Recovered);
        // A manifest-less tree is walked and ignored — no card, no error.
        std::fs::create_dir_all(base.join("Screenshots").join("2026")).expect("stray tree");
        let year = base.join("2026");
        std::fs::create_dir_all(&year).expect("year dir");
        write_session(&year, "keeper-rec real", ManifestStatus::Recovered);

        let listed = scan_recovered_sessions(&base, &[]);
        assert_eq!(listed.len(), 1, "only the real session surfaces");
        assert!(listed[0].session_folder.ends_with("2026/keeper-rec real"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_stops_at_the_depth_cap() {
        let base = scan_temp_dir("depth");
        // Exactly at the cap (8 components below the root): still a candidate.
        let at_cap = base.join("d1/d2/d3/d4/d5/d6/d7");
        std::fs::create_dir_all(&at_cap).expect("at-cap parents");
        write_session(&at_cap, "keeper-rec deep", ManifestStatus::Recovered);
        // One component deeper: its parent is never read_dir'd.
        let too_deep = base.join("e1/e2/e3/e4/e5/e6/e7/e8");
        std::fs::create_dir_all(&too_deep).expect("too-deep parents");
        write_session(&too_deep, "keeper-rec deeper", ManifestStatus::Recovered);

        let listed = scan_recovered_sessions(&base, &[]);
        assert_eq!(listed.len(), 1, "the cap is 8 components below the root");
        assert!(listed[0].session_folder.ends_with("keeper-rec deep"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_descends_past_an_unloadable_intermediate_manifest() {
        let base = scan_temp_dir("stray-manifest");
        let year = base.join("2026");
        std::fs::create_dir_all(&year).expect("year dir");
        // A truncated or hand-edited `manifest.json` in the year folder only
        // NOMINATES a session; the load decides. Treating the probe as the
        // answer made the file a lid: every real session beneath it stayed
        // invisible, permanently.
        std::fs::write(year.join("manifest.json"), b"{ not a manifest").expect("stray manifest");
        let real = write_session(&year, "keeper-rec real", ManifestStatus::Recovered);

        let listed = scan_recovered_sessions(&base, &[]);
        assert_eq!(
            listed.len(),
            1,
            "the session under the stray manifest still surfaces"
        );
        assert_eq!(
            listed[0].session_folder,
            real.to_string_lossy().into_owned()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn scan_stops_at_its_visit_budget() {
        // Depth cannot bound a root that is WIDE — a Movies library, a sync
        // mount — so the walk spends a directory budget too, and truncates
        // rather than failing when it runs out.
        let base = scan_temp_dir("visits");
        for name in ["a", "b", "c", "d"] {
            write_session(
                &base,
                &format!("{name}/deep/keeper-rec"),
                ManifestStatus::Recovered,
            );
        }
        assert_eq!(scan_recovered_sessions(&base, &[]).len(), 4);

        // The four of the base, and two of those below them.
        let truncated = scan_recovered_sessions_within(&base, &[], 6);
        assert_eq!(
            truncated.len(),
            2,
            "a directory that is no recording spends the budget, and it stops the walk"
        );

        // Sessions spend nothing, however many there are.
        let many = base.join("a/deep");
        for index in 0..6 {
            write_session(
                &many,
                &format!("keeper-rec {index}"),
                ManifestStatus::Recovered,
            );
        }
        assert_eq!(scan_recovered_sessions_within(&many, &[], 0).len(), 7);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A fixed civil datetime for the preview tests, so the assertions name the
    /// exact path rather than re-deriving it from the clock they are testing.
    fn preview_ctx(title: Option<&str>) -> RenderCtx {
        RenderCtx {
            year: 2026,
            month: 8,
            day: 5,
            hour: 14,
            minute: 32,
            second: 7,
            title: title.map(str::to_owned),
            seq: 1,
        }
    }

    /// Story 40.2: a fresh install reads the documented default, never `""` and
    /// never the unset sentinel; a stored template that parses is what the read
    /// path returns.

    #[test]
    fn the_path_preview_composes_the_relative_and_absolute_lines() {
        let root = Path::new("/Users/alice/Movies/keeper");

        let titled = compose_path_preview(root, DEFAULT_TEMPLATE, &preview_ctx(Some("Standup")));
        assert_eq!(
            titled.relative_path.as_deref(),
            Some("2026/2026-08-05 1432 standup")
        );
        assert_eq!(
            titled.absolute_path.as_deref(),
            Some("/Users/alice/Movies/keeper/2026/2026-08-05 1432 standup"),
            "the one line of truth: the folder the next recording would use"
        );
        assert_eq!(titled.problem, None);

        // Untitled collapses `{slug}` together with its separator — no trailing
        // space, no "Untitled" placeholder.
        let untitled = compose_path_preview(root, DEFAULT_TEMPLATE, &preview_ctx(None));
        assert_eq!(
            untitled.relative_path.as_deref(),
            Some("2026/2026-08-05 1432")
        );

        // Blank in, default out — the same rule the save path applies, so the
        // preview of an emptied field is the preview of what saving it stores.
        for blank in ["", "   "] {
            assert_eq!(
                compose_path_preview(root, blank, &preview_ctx(Some("Standup"))),
                titled,
                "{blank:?} must preview the default template"
            );
        }

        // A different root moves the absolute line and nothing else.
        let elsewhere = compose_path_preview(
            Path::new("/Volumes/Pendrive"),
            "{yyyy}-{mm}-{dd}",
            &preview_ctx(None),
        );
        assert_eq!(
            elsewhere.absolute_path.as_deref(),
            Some("/Volumes/Pendrive/2026-08-05")
        );
    }

    /// Story 40.2: a template that does not parse previews its REASON and no
    /// path at all — a path beside the reason it cannot be used would invite
    /// the user to believe the path.
    #[test]
    fn the_path_preview_reports_the_parse_reason_and_no_path() {
        let root = Path::new("/Users/alice/Movies/keeper");
        for (template, reason) in [
            (
                "../{yyyy}",
                "a template cannot contain a \".\" or \"..\" folder",
            ),
            (
                "{HH}:{MM}",
                "the character ':' cannot be used in a folder name",
            ),
            (
                "{week}",
                "{week} is not one of the tokens a template understands",
            ),
        ] {
            let preview = compose_path_preview(root, template, &preview_ctx(Some("Standup")));
            assert_eq!(
                preview.problem.as_deref(),
                Some(reason),
                "{template} must preview its own rejection sentence"
            );
            assert_eq!(preview.relative_path, None, "{template}");
            assert_eq!(preview.absolute_path, None, "{template}");
        }
    }

    /// Story 40.2: the preview's clock is the shell's, read once on the way in,
    /// and the ordinal is 1 — the folder the FIRST recording of this minute
    /// gets, not a collision that has not happened.
    #[test]
    fn the_preview_context_mirrors_the_local_clock_at_seq_one() {
        let now = Local::now();
        let ctx = preview_render_ctx(&now, Some("  Standup  "));
        assert_eq!(ctx.year, now.year());
        assert_eq!(ctx.month, now.month());
        assert_eq!(ctx.day, now.day());
        assert_eq!(ctx.hour, now.hour());
        assert_eq!(ctx.minute, now.minute());
        assert_eq!(ctx.second, now.second());
        assert_eq!(ctx.seq, 1, "the ordinal is 1-based and 1 adds nothing");
        assert_eq!(
            ctx.title.as_deref(),
            Some("Standup"),
            "the title arrives trimmed, exactly as `recording_start` trims it"
        );

        // A blank title is the untitled case, not a title that is empty.
        for blank in [None, Some(""), Some("   ")] {
            assert_eq!(preview_render_ctx(&now, blank).title, None, "{blank:?}");
        }
    }

    // --- the template names the session (Story 40.3) -------------------------
    //
    // `recording_start` itself needs a Tauri `State` and a sidecar, so the part
    // this story changes is exercised through `create_session_folder`, which is
    // the whole naming decision: render, ordinal retry, intermediate creation and
    // unwind. `make` stands in for `SessionManifest::create_with_meta` where a
    // test wants a failure the filesystem will not produce on demand.

    /// A fixed local instant, so a rendered name is a constant a test can assert.
    fn start_at(hour: u32, minute: u32, second: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 8, 6, hour, minute, second)
            .single()
            .expect("an unambiguous local instant")
    }

    pub(crate) fn parsed(template: &str) -> PathTemplate {
        PathTemplate::parse(template).expect("the template parses")
    }

    pub(crate) fn reserved_set() -> Arc<Mutex<HashSet<PathBuf>>> {
        Arc::new(Mutex::new(HashSet::new()))
    }

    /// The real creator, with a session id in the metadata like a start has.
    fn real_make(
        session_id: &str,
    ) -> impl FnMut(PathBuf) -> Result<SessionManifest, RecordingError> {
        let meta = keeper_recordings::recording::SessionMeta {
            session_id: Some(session_id.to_owned()),
            ..Default::default()
        };
        move |folder| {
            SessionManifest::create_with_meta(
                folder,
                CaptureTarget::display(None),
                SessionDevices {
                    system_audio: true,
                    microphone: false,
                    camera: false,
                },
                Some(meta.clone()),
                Some("2026-08-06T15:36:22+02:00".to_owned()),
            )
        }
    }

    #[test]
    fn the_default_template_nests_and_creates_the_year_on_demand() {
        let root = scan_temp_dir("start-default");
        let (_, folder, _reservation) = create_session_folder(
            &reserved_set(),
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &start_at(15, 36, 22),
            None,
            real_make("01DEVICE-01SESSION"),
        )
        .expect("the session folder is created");
        assert_eq!(folder, root.join("2026").join("2026-08-06 1536"));
        assert!(
            root.join("2026").is_dir(),
            "the year folder is created on demand"
        );
        assert!(folder.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_start_lands_exactly_where_the_card_previewed() {
        // The defect this story exists to fix: the field report's saved template
        // previewed one path and the recorder created another. Both sides are
        // asserted against each other here, not against a literal, so they cannot
        // drift apart again without this failing.
        let root = scan_temp_dir("start-preview");
        let template = "{yyyy}/{yyyy}-{mm}-{dd} {HH}.{MM} {slug}";
        let now = start_at(15, 36, 22);
        let preview =
            compose_path_preview(&root, template, &preview_render_ctx(&now, Some("Test")));
        let (_, folder, _reservation) = create_session_folder(
            &reserved_set(),
            &root,
            &parsed(template),
            &now,
            Some("Test"),
            real_make("01DEVICE-01SESSION"),
        )
        .expect("the session folder is created");
        assert_eq!(
            preview.absolute_path.as_deref(),
            Some(folder.to_string_lossy().as_ref()),
            "the preview promised a different path than the start created"
        );
        assert_eq!(folder, root.join("2026").join("2026-08-06 15.36 test"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_starts_in_one_minute_get_two_folders() {
        let root = scan_temp_dir("start-collision");
        let reserved = reserved_set();
        let now = start_at(15, 36, 22);
        let (_, first, first_reservation) = create_session_folder(
            &reserved,
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &now,
            Some("Standup"),
            real_make("01DEVICE-01FIRST"),
        )
        .expect("the first session folder");
        // Same minute, same title, same template: only the ordinal can differ.
        let (_, second, _second_reservation) = create_session_folder(
            &reserved,
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &now,
            Some("Standup"),
            real_make("01DEVICE-01SECOND"),
        )
        .expect("the second session folder");
        assert_ne!(first, second, "the second start reused the first folder");
        assert!(first.is_dir() && second.is_dir());
        // Against the renderer, not against a literal or a substring: the story's
        // claim is that the ORDINAL decides the second name, and only asking the
        // template for ordinal 2 can tell that apart from any other disambiguation.
        assert_eq!(
            second,
            session_folder_path(
                &root,
                &parsed(DEFAULT_TEMPLATE).render(&start_render_ctx(&now, Some("Standup"), 2))
            ),
            "the second folder is the template's ordinal-2 render"
        );
        // The colliding attempt reserved the FIRST session's folder before it
        // discovered the collision. Releasing that attempt's guard must not
        // release the live session's reservation, or the recovery pass would
        // rewrite a recording session's manifest underneath it.
        assert!(
            plain_lock(&reserved).contains(&first),
            "the live session's folder was un-reserved by a colliding attempt"
        );
        drop(first_reservation);
        assert!(
            !plain_lock(&reserved).contains(&first),
            "the owning guard did not release the reservation"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_exhausted_ordinal_refuses_and_names_the_path_it_tried() {
        let root = scan_temp_dir("start-exhausted");
        let template = parsed("rec{seq}");
        let now = start_at(15, 36, 22);
        // Occupy every ordinal this start would try.
        for seq in 1..=SESSION_FOLDER_ATTEMPTS {
            let taken = template.render(&start_render_ctx(&now, None, seq));
            std::fs::create_dir_all(session_folder_path(&root, &taken)).expect("occupy");
        }
        let error = create_session_folder(
            &reserved_set(),
            &root,
            &template,
            &now,
            None,
            real_make("01DEVICE-01SESSION"),
        )
        .expect_err("every ordinal is taken");
        let last = template.render(&start_render_ctx(&now, None, SESSION_FOLDER_ATTEMPTS));
        assert!(
            error.message.contains(last.as_str()),
            "the refusal must name the path it tried, got: {}",
            error.message
        );
        assert!(
            !error.retriable,
            "retrying the same 64 ordinals cannot help"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_root_refuses_and_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let root = scan_temp_dir("start-readonly");
        let mut perms = std::fs::metadata(&root)
            .expect("root metadata")
            .permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&root, perms).expect("make the root read-only");
        let outcome = create_session_folder(
            &reserved_set(),
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &start_at(15, 36, 22),
            None,
            real_make("01DEVICE-01SESSION"),
        );
        // Restore BEFORE asserting: a failed assertion here would otherwise
        // unwind past the restore and strand an unwritable directory in the temp
        // root that no later run can clean up.
        let mut restore = std::fs::metadata(&root)
            .expect("root metadata")
            .permissions();
        restore.set_mode(0o755);
        std::fs::set_permissions(&root, restore).expect("restore the root");
        let error = outcome.expect_err("a read-only root cannot hold a session");
        assert!(
            error.message.contains("2026/2026-08-06 1536"),
            "the refusal must name the rendered path, got: {}",
            error.message
        );
        assert!(
            !root.join("2026").exists(),
            "a refused start left an intermediate directory behind"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_creation_unwinds_the_directories_it_made() {
        let root = scan_temp_dir("start-unwind");
        let error = create_session_folder(
            &reserved_set(),
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &start_at(15, 36, 22),
            None,
            // The real creator's shape when the manifest write fails: the leaf
            // exists, its manifest does not.
            |folder: PathBuf| {
                std::fs::create_dir(&folder).expect("the leaf is creatable");
                Err(RecordingError::ManifestIo(
                    "write manifest: disk lied".to_owned(),
                ))
            },
        )
        .expect_err("the manifest write failed");
        assert!(error.message.contains("disk lied"));
        assert!(
            !root.join("2026").join("2026-08-06 1536").exists(),
            "the leaf this attempt created was left behind"
        );
        assert!(
            !root.join("2026").exists(),
            "the year folder this attempt created was left behind"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pre_existing_parent_is_never_unwound() {
        let root = scan_temp_dir("start-keep-parent");
        // Two shapes of "this attempt did not create it": a year folder holding
        // someone else's session, and an EMPTY one. The empty case is the one
        // that matters — a non-empty directory is protected by `remove_dir`'s own
        // ENOTEMPTY, so only the empty one can tell "never registered" apart from
        // "registered and got lucky".
        let occupied = root.join("2026");
        std::fs::create_dir_all(occupied.join("an older session")).expect("older session");
        let empty_root = scan_temp_dir("start-keep-empty-parent");
        let empty_year = empty_root.join("2026");
        std::fs::create_dir(&empty_year).expect("an empty year folder");
        for (root, year) in [(&root, &occupied), (&empty_root, &empty_year)] {
            let error = create_session_folder(
                &reserved_set(),
                root,
                &parsed(DEFAULT_TEMPLATE),
                &start_at(15, 36, 22),
                None,
                |_folder: PathBuf| {
                    Err(RecordingError::ManifestIo(
                        "write manifest: nope".to_owned(),
                    ))
                },
            )
            .expect_err("the manifest write failed");
            assert!(error.message.contains("nope"));
            assert!(
                year.is_dir(),
                "a directory this attempt did not create must never be removed: {year:?}"
            );
        }
        assert!(
            occupied.join("an older session").is_dir(),
            "another session's folder must survive a failed start"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty_root);
    }

    #[test]
    fn the_manifest_carries_the_session_id_and_never_the_destination_root() {
        let root = scan_temp_dir("start-manifest");
        let (_, folder, _reservation) = create_session_folder(
            &reserved_set(),
            &root,
            &parsed(DEFAULT_TEMPLATE),
            &start_at(15, 36, 22),
            Some("Standup"),
            real_make("01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KZAAAAAAAAAAAAAAAAAAAAAA"),
        )
        .expect("the session folder is created");
        let text = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest text");
        assert!(
            text.contains(
                "\"sessionId\": \"01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KZAAAAAAAAAAAAAAAAAAAAAA\""
            ),
            "the manifest must carry the session identity: {text}"
        );
        assert!(
            !text.contains(root.to_string_lossy().as_ref()),
            "the manifest must stay portable — no absolute path: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- a retitle moves the folder, not the identity (Story 40.4) -----------
    //
    // `recording_retitle` needs a Tauri `State`, a registry and a sync engine, so
    // the part this story decides is exercised through `retitle_session_folder`:
    // the live claim, the re-render at the session's OWN instant, the ordinal
    // walk, the `create_dir` + `rename` move, the manifest rewrite and the
    // scaffold unwind.

    /// A fixed local instant on an arbitrary day, for the sessions whose start is
    /// not the one [`start_at`] pins.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(crate) fn local_at(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
    ) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .expect("an unambiguous local instant")
    }

    /// A creator that stamps the manifest with `started_at` the way
    /// `recording_start` does, so a retitle re-renders against a KNOWN instant
    /// whatever zone the test machine is in.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn make_started_at(
        session_id: &str,
        started_at: &DateTime<Local>,
    ) -> impl FnMut(PathBuf) -> Result<SessionManifest, RecordingError> {
        let meta = keeper_recordings::recording::SessionMeta {
            session_id: Some(session_id.to_owned()),
            ..Default::default()
        };
        let stamp = started_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        move |folder| {
            SessionManifest::create_with_meta(
                folder,
                CaptureTarget::display(None),
                SessionDevices {
                    system_audio: true,
                    microphone: false,
                    camera: false,
                },
                Some(meta.clone()),
                Some(stamp.clone()),
            )
        }
    }

    /// Put a finished session on disk the way a completed recording leaves one:
    /// named from `named_at`, stamped `started_at`, titled, with one 100-byte
    /// screen segment in its ledger (the file that must ride along on a move).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(crate) fn seed_session(
        root: &Path,
        template: &PathTemplate,
        named_at: &DateTime<Local>,
        started_at: &DateTime<Local>,
        title: Option<&str>,
        session_id: &str,
    ) -> PathBuf {
        let (mut manifest, folder, _reservation) = create_session_folder(
            &reserved_set(),
            root,
            template,
            named_at,
            title,
            make_started_at(session_id, started_at),
        )
        .expect("the session folder is created");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 100]).expect("segment");
        manifest.reconcile_from_dir().expect("reconcile");
        manifest.retitle(title.map(str::to_owned));
        manifest.status = ManifestStatus::Finalized;
        manifest.write().expect("write manifest");
        folder
    }

    /// The session id every retitle test asserts is byte-identical afterwards.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub(crate) const RETITLE_ID: &str = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KZAAAAAAAAAAAAAAAAAAAAAA";

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_retitle_moves_the_folder_and_never_the_identity() {
        let root = scan_temp_dir("retitle-identity");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        let (manifest, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect("the retitle");
        // Against the renderer, not a literal: the story's claim is that the
        // TEMPLATE decides where a retitled session lands.
        assert_eq!(
            moved,
            session_folder_path(
                &root,
                &template.render(&start_render_ctx(&at, Some("Standup"), 1))
            )
        );
        assert_eq!(moved, root.join("2026").join("2026-08-05 1432 standup"));
        assert!(!folder.exists(), "the session was left in its old folder");
        assert!(
            moved.join("screen-0000.mov").is_file(),
            "the media did not ride along"
        );
        assert_eq!(
            manifest.folder(),
            moved,
            "the manifest still points at the old folder"
        );
        // Byte-identical, read back off disk: the identity is the one thing a
        // retitle may not touch.
        let text = std::fs::read_to_string(moved.join("manifest.json")).expect("manifest text");
        assert!(
            text.contains(&format!("\"sessionId\": \"{RETITLE_ID}\"")),
            "the identity moved with the folder: {text}"
        );
        assert_eq!(
            manifest
                .meta
                .as_ref()
                .and_then(|meta| meta.title.as_deref()),
            Some("Standup")
        );
        // The `session` label follows the folder — it is a label, and a retitle is
        // the one place it is allowed to change.
        assert_eq!(
            Some(manifest.session.as_str()),
            moved.file_name().and_then(|name| name.to_str())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn naming_renaming_and_clearing_land_on_the_rendered_paths() {
        let root = scan_temp_dir("retitle-titles");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let untitled = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        assert_eq!(untitled, root.join("2026").join("2026-08-05 1432"));
        let rendered = |title: Option<&str>| {
            session_folder_path(&root, &template.render(&start_render_ctx(&at, title, 1)))
        };

        let (_, named) = retitle_session_folder(
            &reserved_set(),
            &root,
            &template,
            &untitled,
            Some("Standup"),
        )
        .expect("name an untitled session");
        assert_eq!(named, rendered(Some("Standup")));
        assert_eq!(named, root.join("2026").join("2026-08-05 1432 standup"));

        let (_, renamed) =
            retitle_session_folder(&reserved_set(), &root, &template, &named, Some("Retro"))
                .expect("rename a titled session");
        assert_eq!(renamed, rendered(Some("Retro")));
        assert!(
            renamed.join("screen-0000.mov").is_file(),
            "the media did not ride along the second move"
        );

        // Clearing moves it back to the name an untitled session has, and leaves
        // no title in the manifest at all.
        let (cleared_manifest, cleared) =
            retitle_session_folder(&reserved_set(), &root, &template, &renamed, Some(""))
                .expect("clear the title");
        assert_eq!(cleared, rendered(None));
        assert_eq!(
            cleared, untitled,
            "a cleared title renders the untitled name"
        );
        assert_eq!(
            cleared_manifest
                .meta
                .as_ref()
                .and_then(|meta| meta.title.as_deref()),
            None
        );
        let text = std::fs::read_to_string(cleared.join("manifest.json")).expect("manifest text");
        assert!(
            !text.contains("\"title\""),
            "a cleared title must not be serialized at all: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_retitle_that_renders_the_current_folder_moves_nothing_and_still_retitles() {
        let root = scan_temp_dir("retitle-in-place");
        // No `{slug}`/`{title}` anywhere in this template, so every title renders
        // the folder the session already occupies.
        let template = parsed("{yyyy}/{yyyy}-{mm}-{dd} {HH}{MM}");
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, Some("Standup"), RETITLE_ID);
        let (manifest, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Retro"))
                .expect("the retitle");
        assert_eq!(moved, folder, "nothing renders elsewhere, so nothing moves");
        assert!(folder.join("screen-0000.mov").is_file());
        assert_eq!(
            manifest
                .meta
                .as_ref()
                .and_then(|meta| meta.title.as_deref()),
            Some("Retro"),
            "the title must be rewritten even when the folder does not move"
        );
        let text = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest text");
        assert!(
            text.contains("\"title\": \"Retro\""),
            "the rewritten title never reached disk: {text}"
        );
        assert_eq!(
            std::fs::read_dir(root.join("2026"))
                .expect("read the year")
                .count(),
            1,
            "a retitle that moves nothing created a second folder"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_colliding_retitle_takes_the_next_ordinal_and_leaves_the_occupant_alone() {
        let root = scan_temp_dir("retitle-collision");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        // Ordinal 1 for the new title is already somebody else's folder.
        let occupied = session_folder_path(
            &root,
            &template.render(&start_render_ctx(&at, Some("Standup"), 1)),
        );
        std::fs::create_dir_all(&occupied).expect("occupy ordinal 1");
        std::fs::write(occupied.join("keep.txt"), b"not yours").expect("marker");
        let (_, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect("the retitle");
        assert_eq!(
            moved,
            session_folder_path(
                &root,
                &template.render(&start_render_ctx(&at, Some("Standup"), 2))
            ),
            "the move must take the template's ordinal 2"
        );
        assert_eq!(
            std::fs::read_to_string(occupied.join("keep.txt")).expect("marker"),
            "not yours",
            "the occupying folder was written into"
        );
        assert_eq!(
            std::fs::read_dir(&occupied)
                .expect("read the occupant")
                .count(),
            1,
            "the session was moved inside the occupied folder"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_live_session_is_refused_and_not_one_byte_moves() {
        let root = scan_temp_dir("retitle-live");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        let before = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest text");
        // Exactly what a live (or starting) session holds — the same set the
        // recovery pass's `is_active` predicate reads.
        let reserved = reserved_set();
        plain_lock(&reserved).insert(folder.clone());
        let error = retitle_session_folder(&reserved, &root, &template, &folder, Some("Standup"))
            .expect_err("a recording session cannot be renamed");
        assert_eq!(error.code, IpcErrorCode::RecordingSessionLive);
        assert!(
            !error.retriable,
            "nothing clears while the session is still recording"
        );
        assert!(folder.is_dir(), "the live session's folder moved");
        assert_eq!(
            std::fs::read_to_string(folder.join("manifest.json")).expect("manifest text"),
            before,
            "the live session's manifest was rewritten"
        );
        assert!(
            !session_folder_path(
                &root,
                &template.render(&start_render_ctx(&at, Some("Standup"), 1))
            )
            .exists(),
            "the refused retitle created its destination anyway"
        );
        // The refusal must not release the reservation it found: that entry
        // belongs to the live session, and dropping it would let the recovery
        // pass rewrite a recording manifest.
        assert!(
            plain_lock(&reserved).contains(&folder),
            "the refused retitle un-reserved a live session"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_folder_with_no_manifest_is_not_a_session() {
        let root = scan_temp_dir("retitle-not-a-session");
        let template = parsed(DEFAULT_TEMPLATE);
        let folder = root.join("2026").join("just a folder");
        std::fs::create_dir_all(&folder).expect("a folder that is not a session");
        let error =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect_err("a folder without a manifest is not a session");
        assert!(
            error.message.contains("session manifest"),
            "the refusal must say what it could not read, got: {}",
            error.message
        );
        assert!(folder.is_dir(), "the folder was moved anyway");
        assert_eq!(
            std::fs::read_dir(root.join("2026"))
                .expect("read the year")
                .count(),
            1,
            "the refusal created something under the root"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_exhausted_retitle_refuses_and_names_the_path_it_tried() {
        let root = scan_temp_dir("retitle-exhausted");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        for seq in 1..=SESSION_FOLDER_ATTEMPTS {
            let taken = template.render(&start_render_ctx(&at, Some("Standup"), seq));
            std::fs::create_dir_all(session_folder_path(&root, &taken)).expect("occupy");
        }
        let error =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect_err("every ordinal is taken");
        let last = template.render(&start_render_ctx(
            &at,
            Some("Standup"),
            SESSION_FOLDER_ATTEMPTS,
        ));
        assert!(
            error.message.contains(last.as_str()),
            "the refusal must name the path it tried, got: {}",
            error.message
        );
        assert!(
            !error.retriable,
            "retrying the same 64 ordinals cannot help"
        );
        assert!(
            folder.join("manifest.json").is_file(),
            "the session must stay exactly where it is"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn a_failed_move_unwinds_the_directories_it_made() {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::PermissionsExt;
        let root = scan_temp_dir("retitle-unwind");
        // Root ignores a directory's write bit, so the read-only parent below
        // would not stop `rename` and the test would hard-fail on the
        // environment rather than on the behaviour it defends (a root container
        // is a common CI default once this crate links on Linux). The owner of a
        // file this process just created IS this process's effective uid, so no
        // new dependency is needed to tell; an unreadable root is not root, and
        // running the test is the safe reading of that.
        if std::fs::metadata(&root).is_ok_and(|metadata| metadata.uid() == 0) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        // The title names the PARENT here, so the destination's intermediate is one
        // this attempt must create while the source sits in a DIFFERENT directory —
        // which is what makes the rename, rather than the create, the failure: a
        // rename has to unlink the entry from the source's parent.
        let template = parsed("{slug}-rec/{yyyy}-{mm}-{dd} {HH}{MM}");
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, Some("One"), RETITLE_ID);
        assert_eq!(folder, root.join("one-rec").join("2026-08-05 1432"));
        let source_parent = root.join("one-rec");
        let mut perms = std::fs::metadata(&source_parent)
            .expect("parent metadata")
            .permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&source_parent, perms)
            .expect("make the source's parent read-only");
        let outcome =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Two"));
        // Restore BEFORE asserting: a failed assertion here would otherwise unwind
        // past the restore and strand an unwritable directory in the temp root that
        // no later run can clean up.
        let mut restore = std::fs::metadata(&source_parent)
            .expect("parent metadata")
            .permissions();
        restore.set_mode(0o755);
        std::fs::set_permissions(&source_parent, restore).expect("restore the parent");
        let error = outcome.expect_err("the rename cannot unlink from a read-only parent");
        assert!(
            error.message.contains("two-rec/2026-08-05 1432"),
            "the refusal must name the rendered path, got: {}",
            error.message
        );
        assert!(
            !root.join("two-rec").exists(),
            "the intermediates this attempt created were left behind"
        );
        assert!(
            folder.join("manifest.json").is_file(),
            "the session must stay exactly where it is"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn the_retitle_renders_against_the_sessions_own_start_instant() {
        let root = scan_temp_dir("retitle-own-instant");
        let template = parsed(DEFAULT_TEMPLATE);
        // The folder was named in August; the manifest says the session started in
        // May. A session renamed today must not migrate into today's folder.
        let named_at = local_at(2026, 8, 5, 14, 32);
        let started_at = local_at(2026, 5, 2, 9, 10);
        let folder = seed_session(&root, &template, &named_at, &started_at, None, RETITLE_ID);
        assert_eq!(folder, root.join("2026").join("2026-08-05 1432"));
        let (_, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect("the retitle");
        assert_eq!(
            moved,
            session_folder_path(
                &root,
                &template.render(&start_render_ctx(&started_at, Some("Standup"), 1))
            ),
            "the re-render must use the manifest's instant, not the clock"
        );
        assert_eq!(moved, root.join("2026").join("2026-05-02 0910 standup"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `unix` because the SETUP is not portable, not the behaviour: pushing a
    /// DIRECTORY's mtime into the past needs `File::open` on that directory,
    /// which `futimens` accepts for the owner on ext4 and APFS alike but which
    /// Windows refuses outright (a directory handle needs
    /// `FILE_FLAG_BACKUP_SEMANTICS`, and `set_times` there wants write access).
    /// The same `unix` gate the sibling unwind test carries.
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    #[test]
    fn a_session_with_no_start_stamp_falls_back_to_the_folders_modification_time() {
        let root = scan_temp_dir("retitle-no-stamp");
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, None, RETITLE_ID);
        // A pre-Story-21.5 manifest: no `startedAt` at all. It must still retitle,
        // and it must land where the folder's own mtime renders — never `now`.
        let mut manifest = SessionManifest::load(&folder).expect("load the seeded manifest");
        manifest.started_at = None;
        manifest.write().expect("write the stampless manifest");
        // The write above set the folder's mtime to ~now, which is precisely the
        // value a `Local::now()` fallback would produce — so the mtime is pushed
        // into a DIFFERENT month before the retitle runs. Without this the test
        // passes identically against the fallback the spec forbids.
        let modified = local_at(2026, 5, 2, 9, 10);
        std::fs::File::open(&folder)
            .expect("open the session folder")
            .set_times(
                std::fs::FileTimes::new()
                    .set_accessed(SystemTime::from(modified))
                    .set_modified(SystemTime::from(modified)),
            )
            .expect("push the folder's mtime into the past");
        let (_, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect("a stampless session still retitles");
        // A literal, like its sibling: rendering the assertion through the same
        // `start_render_ctx` the implementation uses would pin nothing.
        assert_eq!(
            moved,
            root.join("2026").join("2026-05-02 0910 standup"),
            "the fallback must be the folder's modification time"
        );
        let now = Local::now();
        assert_ne!(
            moved,
            session_folder_path(
                &root,
                &template.render(&start_render_ctx(&now, Some("Standup"), 1))
            ),
            "the fallback landed the session in the CURRENT month, i.e. it read the clock"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Story 40.4: the re-render must read the six civil fields off the OFFSET
    /// the stamp carries, not off the machine's current zone. Every other retitle
    /// test builds its stamp from `Local`, so all of them round-trip by
    /// construction and none can see this; the stamp here is built with an
    /// explicit `FixedOffset` for exactly that reason.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn the_re_render_uses_the_stamps_own_offset_not_the_machines_zone() {
        let root = scan_temp_dir("retitle-stamp-offset");
        let template = parsed(DEFAULT_TEMPLATE);
        let named_at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &named_at, &named_at, None, RETITLE_ID);
        // 00:30 on New Year's Day at +14:00 — the easternmost offset in use, so
        // every other zone reads this instant as the PREVIOUS year (UTC sees
        // 2025-12-31 1030). Converting to `Local` first therefore renders a
        // different year folder on any machine east of nowhere, which is the
        // migration this pins shut.
        let stamped = FixedOffset::east_opt(14 * 3600)
            .expect("+14:00")
            .with_ymd_and_hms(2026, 1, 1, 0, 30, 0)
            .single()
            .expect("an unambiguous instant");
        let mut manifest = SessionManifest::load(&folder).expect("load the seeded manifest");
        manifest.started_at = Some(stamped.to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
        manifest.write().expect("write the re-stamped manifest");
        let (_, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("Standup"))
                .expect("the retitle");
        assert_eq!(
            moved,
            root.join("2026").join("2026-01-01 0030 standup"),
            "the re-render must use the stamp's own offset, not this machine's zone"
        );
        assert!(
            !root.join("2025").exists(),
            "the retitle re-rendered in the machine's zone and migrated the session across a year"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Story 40.4: on a volume that folds case, `…1432 Standup` and
    /// `…1432 standup` are the SAME directory, so a case-only retitle must take
    /// the in-place branch. A byte comparison of the two `PathBuf`s does not,
    /// and `create_dir` then collides with the session's own folder and hands it
    /// a permanent ` (2)` suffix.
    ///
    /// Adapted rather than skipped where the filesystem is case-sensitive (this
    /// repo's Linux CI, ext4): there the render is a genuinely different folder
    /// and the move is correct, so that branch asserts the move. Both branches
    /// assert the ordinal was NOT bumped, which is the defect either way.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_case_only_retitle_never_takes_an_ordinal() {
        let root = scan_temp_dir("retitle-case-only");
        // `{title}` preserves case where `{slug}` folds it, so this is the only
        // template shape that can render a case-only change at all.
        let template = parsed("{yyyy}/{yyyy}-{mm}-{dd} {HH}{MM} {title}");
        let at = local_at(2026, 8, 5, 14, 32);
        let folder = seed_session(&root, &template, &at, &at, Some("Standup"), RETITLE_ID);
        assert_eq!(folder, root.join("2026").join("2026-08-05 1432 Standup"));
        let folds_case = root.join("2026").join("2026-08-05 1432 STANDUP").is_dir();
        let (manifest, moved) =
            retitle_session_folder(&reserved_set(), &root, &template, &folder, Some("standup"))
                .expect("the retitle");
        if folds_case {
            assert_eq!(
                moved, folder,
                "a case-only retitle must not move the folder"
            );
        } else {
            assert_eq!(
                moved,
                root.join("2026").join("2026-08-05 1432 standup"),
                "on a case-sensitive volume the render IS a different folder"
            );
        }
        assert!(
            !root
                .join("2026")
                .join("2026-08-05 1432 standup (2)")
                .exists(),
            "the retitle collided with the session's own folder and took an ordinal"
        );
        assert_eq!(
            std::fs::read_dir(root.join("2026"))
                .expect("read the year")
                .count(),
            1,
            "a case-only retitle left a second session folder behind"
        );
        assert_eq!(
            manifest
                .meta
                .as_ref()
                .and_then(|meta| meta.title.as_deref()),
            Some("standup"),
            "the new title must be stored even when nothing moves"
        );
        // The label names the directory that actually exists, whichever branch ran.
        assert_eq!(
            Some(manifest.session.as_str()),
            moved.file_name().and_then(|name| name.to_str())
        );
        assert!(moved.join("screen-0000.mov").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_relative_key_refuses_a_path_that_climbs_out_of_the_root() {
        let root = Path::new("/tmp/keeper-root");
        assert_eq!(
            session_relative_key(root, &root.join("2026").join("session")),
            Some("2026/session".to_owned())
        );
        assert_eq!(
            session_relative_key(root, &root.join("..").join("..").join("elsewhere")),
            None,
            "a ..-bearing path is not inside the root, however it strips"
        );
        assert_eq!(
            session_relative_key(root, &root.join("2026").join("..").join("session")),
            None,
            "a .. anywhere in the path defeats the containment check"
        );
        assert_eq!(
            session_relative_key(root, &root.join(".").join("session")),
            Some("session".to_owned()),
            "a leading `.` is dropped by `components`, so it keys the same session"
        );
        assert_eq!(session_relative_key(root, root), None);
    }

    /// Story 40.4: the kept status snapshot is what the frontend re-adopts on
    /// every remount, so a retitle that leaves it naming the old folder hands the
    /// card a path that no longer exists.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn the_session_seed_name_carries_the_extension_its_lfs_rule_names() {
        for audio_only in [false, true] {
            let (name, extension) = session_media_seed(audio_only, "m4a");
            assert_eq!(
                Path::new(&name).extension().and_then(|ext| ext.to_str()),
                Some(extension),
                "{name} does not carry .{extension}"
            );
        }
    }
}
