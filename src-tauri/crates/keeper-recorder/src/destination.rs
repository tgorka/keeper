//! Pure recording destination resolution, settings validation, and capture-source
//! persistence helpers.

use std::path::{Path, PathBuf};

use keeper_core::error::{CoreError, RecordingError};
use keeper_core::vm::{
    IpcError, IpcErrorCode, RecordingCaptureSourcesPatchVm, RecordingCaptureSourcesVm,
    RecordingDestinationKind, RecordingProfileVm, RecordingSettingsVm,
};
use keeper_recordings::recording::path_template::{PathTemplate, DEFAULT_TEMPLATE};

use crate::error::recording_core_error_to_ipc;

/// One sync profile, reduced to the facts a recordings destination turns on
/// (Story 41.2, FR-131; Story 41.7 added the volume, Story 46.10 the subfolder).
///
/// `keeper-sync`'s `SyncProfile` is a thirty-field type that only exists on
/// desktop; this is what the destination decision actually asks of it, mapped in
/// exactly one place ([`destination_profile_row`]). That is what keeps the
/// resolution and both of its refusals ordinary total functions: they compile on
/// iOS, where there is no engine to ask at all, and every degrade path in this
/// story is exercised in a test on a machine with no `git` — which is precisely
/// the machine those paths are about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationProfileRow {
    /// The profile's opaque id — what the destination setting persists.
    pub id: String,
    /// The profile's human name, for the refusal sentences and the VM.
    pub name: String,
    /// The synced folder itself. A plain destination anywhere inside it would be
    /// committed by this profile, which is the ambiguity the setter refuses.
    pub local_path: PathBuf,
    /// Where this profile's recordings live, or `None` when it does not say it
    /// holds them (Story 41.1's `recordings` block absent).
    ///
    /// **One field and not two** — see [`RecordingsPlace`]. Story 46.10 shipped
    /// the resolved root and the head it was joined from as two independent
    /// `Option`s that agreed only by construction; a row that named one without
    /// the other was representable and a reader consulting the head first would
    /// have read a head for a folder that holds no recordings (DW-196).
    pub recordings: Option<RecordingsPlace>,
    /// Whether watch mode is armed. A paused profile is neither a destination nor
    /// a collision — see [`enclosing_destination_profile`].
    pub enabled: bool,
}

/// Where one profile's recordings live: the resolved root, and the
/// profile-relative head it was joined from (Story 46.10, collapsed in 47.5).
///
/// **The two travel together because they are one fact about one `recordings`
/// block.** [`destination_profile_row`] is the only place either is built and
/// it builds both from the same block; making that a single value is what stops
/// a later reader — or a later fixture — writing down a root with no head, or a
/// head for a profile that holds no recordings.
///
/// **The head is CARRIED, never recovered from the root.** A `strip_prefix` back
/// out of the resolved root would come back component-normalised, and
/// `20-media//sessions` and `20-media/sessions` are one root but two different
/// stored values. Only the stored one may be echoed back to `sync_profile_save`
/// by the Destination card's edit box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingsPlace {
    /// The RESOLVED recordings root, exactly as
    /// [`keeper_sync::SyncProfile::recordings_root`] composes it — asked of
    /// `keeper-sync` once and never reimplemented here.
    pub root: PathBuf,
    /// The profile-relative subfolder [`Self::root`] was joined FROM, trimmed
    /// exactly as the join trims, so what the card shows is what the join used.
    pub subfolder: String,
}

impl DestinationProfileRow {
    /// The resolved recordings root, for the readers that only ask *where*.
    ///
    /// Borrowing, so asking the question costs nothing and cannot hand a caller
    /// a root separated from its head.
    pub fn recordings_root(&self) -> Option<&Path> {
        self.recordings.as_ref().map(|place| place.root.as_path())
    }
}

/// This machine's sync profiles, or the reason there are none to be had.
///
/// `Err` is "nobody knows yet": keeper has just started, and who holds the drives has not
/// listed them. It carries a sentence for the log rather than an [`IpcError`], because
/// that is no failure of whatever asked: the destination degrades to the plain-folder
/// answer, says so ([`MissedDestination::NotListed`]), and the recorder keeps working
/// (NFR-34). Only the settings WRITE turns it into a refusal, and only for a submitted
/// profile id it cannot verify.
pub type DestinationProfileTable = Result<Vec<DestinationProfileRow>, String>;

/// The recordings destination as a resolved DECISION rather than a path (Story
/// 41.2, FR-131, UX-DR47): the absolute root, which of the two settings keys
/// produced it, and the profile's id and name when a profile did.
///
/// Composed once, here, so no surface joins a `local_path` and a subfolder
/// itself: `recording_start`, the recovery scans, the palette's reveal and the
/// settings card all read the same answer, and none of them can disagree with
/// where the recorder actually writes.
pub struct RecordingDestination {
    /// The absolute root recordings land under, whichever choice is in force.
    pub root: PathBuf,
    /// Which choice produced [`Self::root`].
    pub kind: RecordingDestinationKind,
    /// The chosen profile's id, under [`RecordingDestinationKind::Profile`] only.
    pub profile_id: Option<String>,
    /// The chosen profile's name, under [`RecordingDestinationKind::Profile`]
    /// only. Resolved from the id on every read, never cached beside it, which is
    /// what makes a rename show up with the same root.
    pub profile_name: Option<String>,
    /// Why [`Self::root`] is the plain folder although recordings belong elsewhere;
    /// `None` where they go where they belong. Whoever starts a recording says it.
    pub missed: Option<MissedDestination>,
}

/// Why a recording does not go into the synced folder it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissedDestination {
    /// Which drives this device has is not known yet, so neither is whether one takes
    /// recordings.
    NotListed,
    /// The chosen one is not on this device, is paused, or keeps no recordings any more.
    NotHere,
}

impl MissedDestination {
    /// What the person has to know of a recording that begins in `root` instead. Without a
    /// full stop, like every warning of a session.
    pub fn sentence(self, root: &Path) -> String {
        let why = match self {
            Self::NotListed => "keeper does not see its drives yet",
            Self::NotHere => "The drive chosen for recordings takes none on this device now",
        };
        format!(
            "{why}: this recording goes into the folder {}",
            root.display()
        )
    }
}

/// The EFFECTIVE recordings destination (Story 41.2): the chosen sync profile's
/// recordings root when that choice still resolves, otherwise Story 19.5's plain
/// folder answer.
///
/// **Total on purpose, in both directions.** Every way a profile answer can fail
/// — the id names no profile, names a paused one, names one that no longer says
/// it holds recordings, or there is no engine to ask because this machine has no
/// usable `git` — degrades to the plain-folder answer and says why at `warn`. A
/// machine with no `git` still records, and a settings surface that refused to
/// load because of a stale id would leave the user with no way to fix the very
/// field that broke it. A `keeper.db` read failure degrades the same way for the
/// same reason; the sibling getters in [`read_recording_settings`] still surface
/// that fault, but the DESTINATION always has a concrete root.
///
/// Takes the profile table as a lazy closure rather than a platform, so it is
/// called at most once and only when a profile id is actually stored: building
/// the engine on a machine with no `git` re-searches `PATH` with a process spawn
/// per candidate (a refusal is deliberately never cached), and the settings read
/// runs on every visit to the Recording pane.
pub fn effective_recording_destination(
    data_dir: &Path,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> RecordingDestination {
    let stored_dir = match keeper_core::registry::get_recording_destination_dir(data_dir) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(%error, "the recording destination folder could not be read; using the default folder");
            None
        }
    };
    let stored_profile = match keeper_core::registry::get_recording_destination_profile(data_dir) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(%error, "the recording destination profile could not be read; using the folder answer");
            None
        }
    };
    resolve_recording_destination(stored_dir, stored_profile, data_dir, profiles)
}

/// Resolve the destination from the (already-fetched) persisted values.
///
/// The precedence, and it is deterministic rather than a guess:
///
/// 1. A stored profile id that still resolves WINS. When the folder key is also
///    set — a state the setter refuses to create, so a hand-edited `config.json`
///    is the only way to reach it — the win is announced at `warn` instead of
///    happening silently.
/// 2. Neither key set, and EXACTLY ONE enabled, recordings-flagged profile
///    exists ⇒ that profile, resolved, with nothing written. Flagging a folder as
///    holding recordings is not something this app does to itself: it is done
///    deliberately through `keeper-syncd`, and it is already the statement "the
///    recordings live here", so honouring it is reading the user's answer rather
///    than inventing one. Two or more is NOT a default — ambiguity resolved by
///    coin toss would put someone's recordings on a remote they did not pick.
/// 3. Everything else is the folder answer, and every degrade rule above wins
///    over the default: a single flagged profile that is paused, gone, or
///    unreadable is the folder answer with its `warn`.
///
/// Pure, so every row of the matrix that ends in a root is asserted without a
/// registry, an engine, or a `git`.
pub fn resolve_recording_destination(
    stored_dir: Option<String>,
    stored_profile_id: Option<String>,
    data_dir: &Path,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> RecordingDestination {
    let folder_key_set = stored_dir.is_some();
    let folder = RecordingDestination {
        root: resolve_destination_dir(stored_dir, data_dir),
        kind: RecordingDestinationKind::Folder,
        profile_id: None,
        profile_name: None,
        missed: None,
    };
    let instead = |folder: RecordingDestination, missed| RecordingDestination {
        missed: Some(missed),
        ..folder
    };
    let Some(id) = stored_profile_id else {
        // An explicitly chosen folder is an answer; only the absence of BOTH keys
        // is the absence of one.
        if folder_key_set {
            return folder;
        }
        return default_recording_destination(folder, profiles);
    };
    if folder_key_set {
        tracing::warn!(
            profile = %id,
            "both recording destination keys are set; the synced folder wins and the next write clears the other"
        );
    }
    let rows = match profiles() {
        Ok(rows) => rows,
        Err(reason) => {
            // Asked at each start of keeper, and the answer comes a moment later.
            tracing::debug!(
                %reason,
                profile = %id,
                "the synced folders are not listed, so the chosen one is not resolved yet"
            );
            return instead(folder, MissedDestination::NotListed);
        }
    };
    let Some(row) = rows.into_iter().find(|row| row.id == id) else {
        tracing::warn!(
            profile = %id,
            "the chosen synced folder is no longer set up on this machine; recording into the plain folder instead"
        );
        return instead(folder, MissedDestination::NotHere);
    };
    if !row.enabled {
        tracing::warn!(
            profile = %id,
            "the chosen synced folder is paused, so nothing recorded there would be committed; recording into the plain folder instead"
        );
        return instead(folder, MissedDestination::NotHere);
    }
    let Some(place) = row.recordings else {
        tracing::warn!(
            profile = %id,
            "the chosen synced folder no longer says it holds recordings; recording into the plain folder instead"
        );
        return instead(folder, MissedDestination::NotHere);
    };
    // Story 41.7: an absent volume is NOT a fourth degrade. The three above mean
    // "this destination is not a destination any more"; a pendrive in a drawer
    // means "this destination is fine and is not here right now", and quietly
    // landing a recording somewhere other than where the card said is the one
    // outcome this epic must not add. So the volume rides along and
    // `recording_start` refuses on it — the resolution stays total, and the card
    // keeps naming the folder the owner actually chose.
    RecordingDestination {
        root: place.root,
        kind: RecordingDestinationKind::Profile,
        profile_id: Some(row.id),
        profile_name: Some(row.name),
        missed: None,
    }
}

/// The destination when the owner has chosen nothing at all (Story 41.2, the
/// `tgdrive` case): the one folder that says it holds recordings, if there is
/// exactly one.
///
/// **Nothing is written.** This is a RESOLUTION, so the settings keys stay empty
/// and the first explicit choice writes as usual. That is what makes it honest:
/// the card renders the profile answer with its consequence because that IS where
/// a recording started now would land, and no render has silently redirected
/// anyone's recordings to a remote.
///
/// **Why exactly one.** With two flagged folders there is no default to be had —
/// choosing between them here would be a coin toss with a push at the end of it,
/// and the picker is right there. With none, the surface is exactly today's.
pub fn default_recording_destination(
    folder: RecordingDestination,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> RecordingDestination {
    let rows = match profiles() {
        Ok(rows) => rows,
        Err(reason) => {
            tracing::debug!(
                %reason,
                "the synced folders are not listed, so whether one of them is the default is not known yet"
            );
            return RecordingDestination {
                missed: Some(MissedDestination::NotListed),
                ..folder
            };
        }
    };
    let mut flagged = rows.into_iter().filter_map(|row| {
        let root = row.recordings.filter(|_| row.enabled)?.root;
        Some((row.id, row.name, root))
    });
    let Some((id, name, root)) = flagged.next() else {
        return folder;
    };
    if flagged.next().is_some() {
        tracing::debug!(
            "more than one synced folder holds recordings, so there is no default; recording into the plain folder until one is chosen"
        );
        return folder;
    }
    tracing::info!(
        profile = %id,
        "no destination has been chosen and exactly one synced folder holds recordings, so that is where recordings land"
    );
    // The implicit default carries its volume for the same reason the explicit
    // choice does: the card states this root, so a recording must land in it or
    // not happen. An unplugged default is refused, never redirected.
    RecordingDestination {
        root,
        kind: RecordingDestinationKind::Profile,
        profile_id: Some(id),
        profile_name: Some(name),
        missed: None,
    }
}

/// The enabled profile whose folder CONTAINS `path`, deepest match first (Story
/// 41.2) — the collision the plain-folder refusal is about.
///
/// The shape of `crate::sync::profile_for_path` over the reduced rows, and it
/// skips disabled profiles for that function's reason and one more: the
/// resolution above degrades for a paused profile and the picker does not offer
/// one, so `enabled` means exactly one thing everywhere in this story — a paused
/// folder is neither a destination nor a collision. The trade-off is real and
/// accepted: a folder chosen inside a paused profile's tree becomes ambiguous if
/// that profile is ever resumed. The alternative refuses the folder while also
/// refusing the profile it names, which is a dead end from this surface.
pub fn enclosing_destination_profile<'a>(
    rows: &'a [DestinationProfileRow],
    path: &Path,
) -> Option<&'a DestinationProfileRow> {
    let mut deepest: Option<&'a DestinationProfileRow> = None;
    for row in rows {
        if !row.enabled || !path.starts_with(&row.local_path) {
            continue;
        }
        let deeper = deepest.is_none_or(|held| {
            row.local_path.components().count() > held.local_path.components().count()
        });
        if deeper {
            deepest = Some(row);
        }
    }
    deepest
}

/// Resolve the effective destination folder from the (already-fetched) persisted
/// value. Only an ABSOLUTE persisted path is honored; a relative value (e.g. a
/// hand-edited or corrupted `recording.destination_dir` row) is rejected in
/// favor of the default, so the VM's "always a concrete absolute folder"
/// guarantee holds and no session is ever created under keeper's cwd. Pure so
/// the invariant is unit-tested without a registry/tempdir.
pub fn resolve_destination_dir(stored: Option<String>, data_dir: &Path) -> PathBuf {
    if let Some(dir) = stored {
        let path = PathBuf::from(dir);
        if path.is_absolute() {
            return path;
        }
    }
    dirs::video_dir()
        .unwrap_or_else(|| data_dir.to_path_buf())
        .join("keeper")
}

/// Resolve the EFFECTIVE recording path template (Story 40.2, AD-65): the
/// persisted user choice when one exists and still parses, otherwise
/// [`DEFAULT_TEMPLATE`]. The sibling of [`effective_destination_dir`], and it
/// exists for the same reason — the UI always receives a concrete value, and
/// "unset vs default" never reaches the frontend.
pub fn effective_path_template(data_dir: &Path) -> Result<String, IpcError> {
    let stored = keeper_core::registry::get_recording_path_template(data_dir)
        .map_err(recording_core_error_to_ipc)?;
    Ok(resolve_path_template(stored))
}

/// Resolve the effective template from the (already-fetched) persisted value.
///
/// Only a template that still PARSES is honored. A stored one that does not is
/// not an error here: `import_config_file` writes every `config.json` key into
/// the settings table verbatim and validates nothing, so a hand-edited row can
/// hold anything at all — and a settings surface that refused to load because
/// of it would leave the user with no way to fix the very field that broke it.
/// Degrading to the documented default on READ is the rule the fps and codec
/// getters already follow. The write path is where a bad template is refused,
/// out loud, with its reason. Pure so the invariant is unit-tested without a
/// registry/tempdir.
pub fn resolve_path_template(stored: Option<String>) -> String {
    stored
        .filter(|raw| PathTemplate::parse(raw).is_ok())
        .unwrap_or_else(|| DEFAULT_TEMPLATE.to_owned())
}

/// The blocking body of [`recording_settings_get`], shared with
/// [`recording_settings_set`]'s re-read so there is exactly one definition of
/// "effective settings" and the write path never returns a value the read path
/// would not.
///
/// `profiles` is the destination resolution's lazy view of this machine's synced
/// folders (Story 41.2) — consulted only when a profile id is actually stored,
/// and injected rather than derived from a platform so every degrade row is
/// asserted without an engine.
pub fn read_recording_settings(
    data_dir: &Path,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> Result<RecordingSettingsVm, IpcError> {
    let destination = effective_recording_destination(data_dir, profiles);
    Ok(RecordingSettingsVm {
        segment_mb: keeper_core::registry::get_recording_segment_mb(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        duration_cap_minutes: keeper_core::registry::get_recording_duration_cap_minutes(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        destination_dir: destination.root.to_string_lossy().into_owned(),
        destination_kind: destination.kind,
        destination_profile_id: destination.profile_id,
        destination_profile_name: destination.profile_name,
        destination_stands_in: destination.missed.is_some(),
        fps: keeper_core::registry::get_recording_fps(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        codec: keeper_core::registry::get_recording_codec(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        scale_percent: keeper_core::registry::get_recording_scale_percent(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        echo_cancellation: keeper_core::registry::get_recording_echo_cancellation(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        path_template: effective_path_template(data_dir)?,
    })
}

/// Read which sources the next Recording Session captures (spec *Recording
/// remembers which sources are on*). Absent or unrecognized keys read as ON.
pub fn read_capture_sources(data_dir: &Path) -> Result<RecordingCaptureSourcesVm, IpcError> {
    Ok(RecordingCaptureSourcesVm {
        system_audio: keeper_core::registry::get_recording_system_audio(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        microphone: keeper_core::registry::get_recording_microphone(data_dir)
            .map_err(recording_core_error_to_ipc)?,
        camera: keeper_core::registry::get_recording_camera(data_dir)
            .map_err(recording_core_error_to_ipc)?,
    })
}

/// The blocking body of [`recording_capture_sources_set`]: write every answer
/// the patch carries, then re-read the effective triple.
pub fn write_capture_sources(
    data_dir: &Path,
    patch: RecordingCaptureSourcesPatchVm,
) -> Result<RecordingCaptureSourcesVm, IpcError> {
    if let Some(enabled) = patch.system_audio {
        keeper_core::registry::set_recording_system_audio(data_dir, enabled)
            .map_err(recording_core_error_to_ipc)?;
    }
    if let Some(enabled) = patch.microphone {
        keeper_core::registry::set_recording_microphone(data_dir, enabled)
            .map_err(recording_core_error_to_ipc)?;
    }
    if let Some(enabled) = patch.camera {
        keeper_core::registry::set_recording_camera(data_dir, enabled)
            .map_err(recording_core_error_to_ipc)?;
    }
    read_capture_sources(data_dir)
}

/// Why a submitted recordings destination is refused, in the words the surface
/// prints (Story 41.2, UX-DR47).
///
/// One type so each sentence is written once and asserted in a test rather than
/// guessed at — the same reason [`echo_cancellation_locked_error`] is a named
/// function. Every message says what is wrong AND what to do next, and each of
/// the ones about a synced folder NAMES it: a refusal that will not say which
/// folder it collided with is the kind of message people file tickets about.
///
/// Built here rather than as a `keeper-core` `RecordingError` because a sync
/// profile is something only the shell knows about (AD-40 keeps the two crates
/// apart), and these sentences quote a profile's name.
pub enum DestinationRefusal {
    /// `kind: profile` with no id — a malformed submission, not a downgrade to
    /// the folder choice: silently recording somewhere the user did not choose is
    /// the whole failure mode this story exists to remove.
    NoProfileChosen,
    /// The id names no profile on this machine.
    UnknownProfile,
    /// The named profile is paused, so nothing recorded there would be committed.
    PausedProfile(String),
    /// The named profile does not say it holds recordings (Story 41.1's flag),
    /// which is a thing only `keeper-syncd` sets — never this surface.
    NotRecordingsProfile(String),
    /// There is no engine to verify the id against (no usable `git`).
    ProfilesUnreadable,
    /// A plain folder inside a synced folder's tree that is not its recordings
    /// root — the ambiguous case that would otherwise sync by accident.
    /// `offers_recordings` picks the next step that actually exists.
    InsideSyncedFolder {
        /// The synced folder the choice would have collided with.
        profile: String,
        /// Whether that folder can be chosen as the destination instead.
        offers_recordings: bool,
    },
}

impl DestinationRefusal {
    /// The sentence the settings surface renders verbatim beside the control.
    pub fn message(&self) -> String {
        match self {
            Self::NoProfileChosen => {
                "no synced folder was chosen — pick one, or record into a plain folder instead"
                    .to_owned()
            }
            Self::UnknownProfile => {
                "that synced folder is not set up on this machine — pick another destination"
                    .to_owned()
            }
            Self::PausedProfile(profile) => format!(
                "the synced folder \"{profile}\" is paused, so nothing recorded there would be committed — resume it, or pick another destination"
            ),
            Self::NotRecordingsProfile(profile) => format!(
                "the synced folder \"{profile}\" doesn't hold recordings — pick one that does, or record into a plain folder instead"
            ),
            Self::ProfilesUnreadable => {
                "keeper doesn't see its synced folders yet, so none of them can be chosen — try again in a moment"
                    .to_owned()
            }
            Self::InsideSyncedFolder {
                profile,
                offers_recordings: true,
            } => format!(
                "that folder is inside the synced folder \"{profile}\", so recordings there would be committed by it without anything saying so — choose the synced folder \"{profile}\" itself, or a folder outside it"
            ),
            Self::InsideSyncedFolder {
                profile,
                offers_recordings: false,
            } => format!(
                "that folder is inside the synced folder \"{profile}\", so recordings there would be committed by it without anything saying so — choose a folder outside it, or let \"{profile}\" say it holds recordings"
            ),
        }
    }

    /// Only "the synced folders could not be read" can succeed on a retry —
    /// installing a usable `git` changes that answer. Every other refusal is a
    /// statement about the submitted value, and resubmitting it fails the same way.
    ///
    /// The two volume refusals (Story 41.7) are deliberately in the second group,
    /// even though plugging the drive in does change the answer. `retriable` is
    /// read as "try the identical request again and it may work", and nothing
    /// keeper does can attach a drive: a retry with the stick still in a drawer
    /// fails identically, and inviting an automatic one would spin a loop around
    /// a human action. The message says what the human has to do instead.
    pub fn retriable(&self) -> bool {
        matches!(self, Self::ProfilesUnreadable)
    }

    pub fn into_error(self) -> IpcError {
        IpcError {
            code: IpcErrorCode::RecordingDestinationRefused,
            message: self.message(),
            account_id: None,
            retriable: self.retriable(),
        }
    }
}

/// Which settings key a submitted destination becomes (Story 41.2).
///
/// Exactly one variant, because exactly one key is ever in force: writing either
/// clears the other, so the state the getter has to resolve profile-first cannot
/// be created by this command at all.
pub enum DestinationChoice {
    /// Store this folder under `recording.destination_dir` (blank CLEARS it, which
    /// reads back as the default root) and clear the profile key.
    Folder(String),
    /// Store this profile id under `recording.destination_profile_id` and clear
    /// the folder key.
    Profile(String),
    /// Leave both keys: what was handed back is a folder that stands in for the choice.
    Kept,
}

/// Decide what a submitted destination becomes, or refuse it — BEFORE anything is
/// written (Story 41.2, FR-131, UX-DR47).
///
/// `destination_kind` is the discriminator: under `Profile` the folder field is an
/// answer this command produced rather than a question the user asked, and under
/// `Folder` the id is. The two refusals are the ambiguities the epic refuses to
/// let happen quietly — a profile that cannot hold recordings, and a folder that
/// would be committed by a synced folder with nothing anywhere saying so — plus
/// the one exception that is not ambiguous at all: a folder that IS a synced
/// folder's recordings root is the same place as that profile's choice, and only
/// one of the two carries the consequence, so it is normalised to the profile.
pub fn destination_choice(
    settings: &RecordingSettingsVm,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> Result<DestinationChoice, IpcError> {
    match settings.destination_kind {
        RecordingDestinationKind::Folder if settings.destination_stands_in => {
            Ok(DestinationChoice::Kept)
        }
        RecordingDestinationKind::Profile => {
            let id = settings
                .destination_profile_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| DestinationRefusal::NoProfileChosen.into_error())?;
            // Unverifiable is refused here, unlike on the read side: storing a
            // choice keeper cannot resolve would hand the user a destination that
            // silently is not the one they picked.
            let rows = profiles().map_err(|reason| {
                tracing::warn!(
                    %reason,
                    "recording settings: a synced destination cannot be verified, so it is refused"
                );
                DestinationRefusal::ProfilesUnreadable.into_error()
            })?;
            let row = rows
                .iter()
                .find(|row| row.id == id)
                .ok_or_else(|| DestinationRefusal::UnknownProfile.into_error())?;
            if !row.enabled {
                return Err(DestinationRefusal::PausedProfile(row.name.clone()).into_error());
            }
            if row.recordings.is_none() {
                return Err(DestinationRefusal::NotRecordingsProfile(row.name.clone()).into_error());
            }
            Ok(DestinationChoice::Profile(id.to_owned()))
        }
        RecordingDestinationKind::Folder => {
            let submitted = settings.destination_dir.trim();
            // Blank is not a refusal: it clears the key and the effective read
            // returns the `~/Movies/keeper` default, which is both how a surface
            // says "back to the default folder" and how it leaves a profile.
            if submitted.is_empty() {
                return Ok(DestinationChoice::Folder(String::new()));
            }
            // A machine with no usable `git` has no synced folders to collide
            // with and must still be able to choose where it records (NFR-34), so
            // here the missing table skips the check out loud rather than
            // becoming a refusal.
            let rows = match profiles() {
                Ok(rows) => rows,
                Err(reason) => {
                    tracing::warn!(
                        %reason,
                        "recording settings: the chosen folder could not be checked against the synced folders"
                    );
                    return Ok(DestinationChoice::Folder(submitted.to_owned()));
                }
            };
            let folder = Path::new(submitted);
            match enclosing_destination_profile(&rows, folder) {
                Some(row) if row.recordings_root() == Some(folder) => {
                    tracing::info!(
                        profile = %row.id,
                        "recording settings: the chosen folder IS a synced folder's recordings root, so it is stored as that choice"
                    );
                    Ok(DestinationChoice::Profile(row.id.clone()))
                }
                Some(row) => Err(DestinationRefusal::InsideSyncedFolder {
                    profile: row.name.clone(),
                    offers_recordings: row.recordings.is_some(),
                }
                .into_error()),
                None => Ok(DestinationChoice::Folder(submitted.to_owned())),
            }
        }
    }
}

/// The picker rows for a profile table, dropping the ones that are not a
/// destination. Split from the command so the filter is asserted without an
/// engine.
pub fn destination_profile_vms(table: &DestinationProfileTable) -> Vec<RecordingProfileVm> {
    let rows = match table {
        Ok(rows) => rows,
        Err(reason) => {
            tracing::warn!(
                %reason,
                "the synced folders could not be read, so the destination picker offers none"
            );
            return Vec::new();
        }
    };
    rows.iter()
        .filter(|row| row.enabled)
        .filter_map(|row| {
            // One `?` on one field, because a row that cannot say where its
            // recordings live is not a destination — and since DW-196 there is
            // no way for it to name a root without the head beside it.
            let place = row.recordings.as_ref()?;
            Some(RecordingProfileVm {
                id: row.id.clone(),
                name: row.name.clone(),
                recordings_root: place.root.to_string_lossy().into_owned(),
                subfolder: place.subfolder.clone(),
            })
        })
        .collect()
}

/// The rejection a `recording_settings_set` earns for trying to change echo
/// cancellation while a Recording Session is live (Story 22.7).
///
/// Not retriable: the answer does not change until the session ends. Shared
/// with the guard's test so the message the UI shows is asserted, not guessed.
pub fn echo_cancellation_locked_error() -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: "echo cancellation cannot be changed while a recording is running".to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// The blocking body of [`recording_settings_set`]: the Story 22.7 liveness
/// guard, then every write, then the effective re-read — in one hop, so no
/// other command can observe a half-written settings row from between them.
///
/// Split out so the guard is unit-testable without an `AppState`: `session_live`
/// is the caller's snapshot of "a Recording Session is running right now"
/// (`live_snapshot` + `RecordingUiState::is_live`).
pub fn write_recording_settings(
    data_dir: &Path,
    settings: &RecordingSettingsVm,
    session_live: bool,
    profiles: &dyn Fn() -> DestinationProfileTable,
) -> Result<RecordingSettingsVm, IpcError> {
    // Reject BEFORE any write: a rejected request must leave the settings table
    // byte-for-byte as it was, not half-applied with only the echo row refused.
    if session_live {
        let stored = keeper_core::registry::get_recording_echo_cancellation(data_dir)
            .map_err(recording_core_error_to_ipc)?;
        if stored != settings.echo_cancellation {
            return Err(echo_cancellation_locked_error());
        }
    }
    // Story 40.2, same block for the same reason: the eight writes below are
    // sequential, so a template refused halfway through would leave the table
    // holding a new segment size, a new destination and the OLD template. Blank
    // is not a refusal — it clears the key, and the effective read then returns
    // `DEFAULT_TEMPLATE`, which is how "clearing the field restores the
    // documented default" is spelled. Validated, never sanitised: nothing here
    // rewrites the template into one that would have parsed.
    if !settings.path_template.trim().is_empty() {
        PathTemplate::parse(&settings.path_template).map_err(|reason| {
            recording_core_error_to_ipc(CoreError::Recording(RecordingError::TemplateInvalid {
                reason,
            }))
        })?;
    }
    // Story 41.2, in the same block and for the same reason, one step further:
    // the destination is a DECISION, so what a submission MEANS is settled here,
    // before any row moves. A refusal leaves the table untouched, and an accepted
    // one names exactly one of the two keys — the other is cleared below, which is
    // what makes "exactly one key in force" true by construction rather than by
    // convention.
    let choice = destination_choice(settings, profiles)?;
    keeper_core::registry::set_recording_segment_mb(data_dir, settings.segment_mb)
        .map_err(recording_core_error_to_ipc)?;
    keeper_core::registry::set_recording_duration_cap_minutes(
        data_dir,
        settings.duration_cap_minutes,
    )
    .map_err(recording_core_error_to_ipc)?;
    // The losing key is CLEARED, not left behind: a stale folder beside a live
    // profile choice is the ambiguous state the getter has to resolve
    // profile-first, and this command is what keeps it unreachable.
    match &choice {
        DestinationChoice::Folder(dir) => {
            keeper_core::registry::set_recording_destination_dir(data_dir, dir)
                .map_err(recording_core_error_to_ipc)?;
            keeper_core::registry::set_recording_destination_profile(data_dir, "")
                .map_err(recording_core_error_to_ipc)?;
        }
        DestinationChoice::Profile(id) => {
            keeper_core::registry::set_recording_destination_profile(data_dir, id)
                .map_err(recording_core_error_to_ipc)?;
            keeper_core::registry::set_recording_destination_dir(data_dir, "")
                .map_err(recording_core_error_to_ipc)?;
        }
        DestinationChoice::Kept => {}
    }
    keeper_core::registry::set_recording_fps(data_dir, settings.fps)
        .map_err(recording_core_error_to_ipc)?;
    keeper_core::registry::set_recording_codec(data_dir, &settings.codec)
        .map_err(recording_core_error_to_ipc)?;
    keeper_core::registry::set_recording_scale_percent(data_dir, settings.scale_percent)
        .map_err(recording_core_error_to_ipc)?;
    keeper_core::registry::set_recording_echo_cancellation(data_dir, settings.echo_cancellation)
        .map_err(recording_core_error_to_ipc)?;
    keeper_core::registry::set_recording_path_template(data_dir, &settings.path_template)
        .map_err(recording_core_error_to_ipc)?;
    read_recording_settings(data_dir, profiles)
}

/// The nearest existing ancestor of `path`, including `path` itself (Story
/// 20.4): the palette's "Open Recordings Folder" reveals the effective
/// destination even before the first session ever created it — falling back up
/// the tree (ultimately to `/`, which always exists) rather than erroring on a
/// not-yet-created folder. Pure over the filesystem probe.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn nearest_existing_ancestor(path: &Path) -> PathBuf {
    // Require a real directory, not merely an existing path: `reveal_item_in_dir`
    // expects a folder, so an ancestor that resolves to a regular file (a
    // misconfigured destination nested under a file) must be skipped in favour of
    // the first true directory above it. Root always exists as a directory, so
    // `find` succeeds in practice; the fallback keeps the fn total.
    path.ancestors()
        .find(|candidate| candidate.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    use crate::session::tests::scan_temp_dir;
    use keeper_recordings::recording::MicSelection;

    #[test]
    fn resolve_destination_dir_honors_absolute_and_falls_back_otherwise() {
        // Story 19.5: an absolute persisted folder is honored verbatim.
        let data_dir = Path::new("/var/keeper-data");
        assert_eq!(
            resolve_destination_dir(Some("/Users/x/Recordings".to_owned()), data_dir),
            PathBuf::from("/Users/x/Recordings")
        );
        // A relative (hand-edited/corrupt) value is rejected → an absolute
        // default, keeping the "always a concrete absolute folder" invariant.
        let relative = resolve_destination_dir(Some("relative/path".to_owned()), data_dir);
        assert!(relative.is_absolute());
        assert!(relative.ends_with("keeper"));
        // Unset resolves to the same absolute default.
        let unset = resolve_destination_dir(None, data_dir);
        assert!(unset.is_absolute());
        assert!(unset.ends_with("keeper"));
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn reveal_resolves_to_the_nearest_existing_ancestor() {
        let base = scan_temp_dir("reveal");
        // An existing folder reveals itself.
        assert_eq!(nearest_existing_ancestor(&base), base);
        // A not-yet-created destination resolves up to its nearest existing
        // ancestor — one and several levels deep.
        assert_eq!(nearest_existing_ancestor(&base.join("keeper")), base);
        assert_eq!(
            nearest_existing_ancestor(&base.join("missing/deeper/keeper")),
            base
        );
        // A regular file is NOT a valid reveal ancestor: a destination nested
        // under a file skips the file and resolves to the first real directory.
        let file = base.join("not-a-dir");
        std::fs::write(&file, b"x").expect("write temp file");
        assert_eq!(nearest_existing_ancestor(&file.join("keeper")), base);
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- Story 22.7: echo cancellation ------------------------------------

    /// A throwaway data dir for the registry-backed settings tests.
    fn settings_temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "keeper-ipc-echo-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the test data dir");
        dir
    }

    /// The empty profile table (Story 41.2), for every settings test that is not
    /// about the destination CHOICE.
    ///
    /// Injected rather than derived from a platform so nothing here can reach a
    /// real engine — which would open this machine's own `sync.db` as a side
    /// effect of asserting a frame rate — and so the "no synced folders at all"
    /// state, which is most machines, is the default every test runs under.
    fn no_profiles() -> DestinationProfileTable {
        Ok(Vec::new())
    }

    /// The VM a fresh install reads, with `destination_dir` filled from the
    /// same resolver the read path uses (it is echoed back, never clamped).
    fn settings_vm(dir: &Path, echo_cancellation: bool) -> RecordingSettingsVm {
        let mut vm =
            read_recording_settings(dir, &no_profiles).expect("read the effective settings");
        vm.echo_cancellation = echo_cancellation;
        vm
    }

    /// Story 22.7: a fresh install reads echo cancellation OFF (owner decision
    /// 2026-08-05 — the processing is opt-in), and a write round-trips through
    /// the registry into the effective VM.
    #[test]
    fn recording_settings_read_and_write_carry_echo_cancellation() {
        let dir = settings_temp_dir();
        assert!(
            !read_recording_settings(&dir, &no_profiles)
                .expect("fresh read")
                .echo_cancellation,
            "a fresh install must read echo cancellation off"
        );

        let on = settings_vm(&dir, true);
        let effective = write_recording_settings(&dir, &on, false, &no_profiles)
            .expect("write with no live session");
        assert!(
            effective.echo_cancellation,
            "the effective VM must reflect the write"
        );
        assert!(
            read_recording_settings(&dir, &no_profiles)
                .expect("re-read")
                .echo_cancellation
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Spec *Recording remembers which sources are on*: the three capture flags
    /// read ON on a fresh install and round-trip, so a source turned off is
    /// still off after the relaunch that used to forget it.
    #[test]
    fn capture_sources_read_on_by_default_and_remember_being_turned_off() {
        let dir = settings_temp_dir();
        let fresh = read_capture_sources(&dir).expect("fresh read");
        assert!(fresh.system_audio, "a fresh install captures system audio");
        assert!(fresh.microphone, "a fresh install captures the microphone");
        assert!(fresh.camera, "a fresh install records the camera");

        keeper_core::registry::set_recording_microphone(&dir, false).expect("turn the mic off");
        let after_camera = write_capture_sources(
            &dir,
            RecordingCaptureSourcesPatchVm {
                camera: Some(false),
                ..Default::default()
            },
        )
        .expect("turn the camera off");
        assert!(!after_camera.camera);
        assert!(
            !after_camera.microphone,
            "a patch carrying one answer must not overwrite the stored others — \
             a toggle made before the launch's read landed would otherwise \
             persist the shipped defaults over what this device chose"
        );
        let reread = read_capture_sources(&dir).expect("re-read");
        assert!(
            !reread.microphone,
            "off survives the read that starts a session"
        );
        assert!(!reread.camera);
        assert!(reread.system_audio, "the untouched flag is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The capture sources are NOT part of the settings VM, and a settings write
    /// therefore cannot move them. That separation is the whole reason the
    /// narrow command exists: `write_recording_settings` settles the destination
    /// (naming one key and clearing the other) from a VM that is a lossy READ,
    /// so a camera toggle riding along could persist a degraded folder answer
    /// over a synced destination and never give it back.
    #[test]
    fn a_settings_write_leaves_the_capture_sources_alone() {
        let dir = settings_temp_dir();
        keeper_core::registry::set_recording_camera(&dir, false).expect("turn the camera off");
        let settings = read_recording_settings(&dir, &no_profiles).expect("read the settings");
        write_recording_settings(&dir, &settings, false, &no_profiles).expect("write them back");
        assert!(
            !read_capture_sources(&dir).expect("re-read").camera,
            "a settings write must not resurrect a source the person turned off"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 22.7: while a session is LIVE, a request that CHANGES echo
    /// cancellation is rejected before any write — not one row moves, not even
    /// the unrelated ones in the same request.
    #[test]
    fn recording_settings_set_rejects_a_changed_echo_cancellation_while_live() {
        let dir = settings_temp_dir();
        let before = read_recording_settings(&dir, &no_profiles).expect("baseline read");
        assert!(!before.echo_cancellation, "baseline is off");

        let mut request = settings_vm(&dir, true);
        // A co-edited field in the SAME request must not sneak through.
        request.fps = 60;
        let error = write_recording_settings(&dir, &request, true, &no_profiles)
            .expect_err("a changed echo cancellation must be rejected while live");
        assert_eq!(error.code, IpcErrorCode::Internal);
        assert!(!error.retriable, "the answer cannot change until stop");
        assert_eq!(
            error.message, "echo cancellation cannot be changed while a recording is running",
            "the honest message the UI shows"
        );

        let after = read_recording_settings(&dir, &no_profiles).expect("post-rejection read");
        assert_eq!(after, before, "a rejected request must write NOTHING");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 22.7: while live, a request that leaves echo cancellation ALONE
    /// applies normally — the guard refuses a change, not every edit.
    #[test]
    fn recording_settings_set_applies_other_fields_while_live() {
        let dir = settings_temp_dir();
        let mut request = settings_vm(&dir, false);
        request.fps = 60;
        request.codec = "hevc".to_owned();

        let effective = write_recording_settings(&dir, &request, true, &no_profiles)
            .expect("an unchanged echo value applies");
        assert_eq!(effective.fps, 60);
        assert_eq!(effective.codec, "hevc");
        assert!(!effective.echo_cancellation, "unchanged, and still off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 22.7: `recording_start` populates `MicSelection.echo_cancellation`
    /// from the registry, so the persisted switch is what reaches the wire —
    /// and the key rides ONLY inside the mic block.
    #[test]
    fn start_time_mic_selection_takes_echo_cancellation_from_the_registry() {
        let dir = settings_temp_dir();
        for stored in [true, false] {
            keeper_core::registry::set_recording_echo_cancellation(&dir, stored)
                .expect("persist the switch");
            let echo_cancellation =
                keeper_core::registry::get_recording_echo_cancellation(&dir).expect("read back");
            assert_eq!(echo_cancellation, stored);

            // The composition `recording_start` performs: one step, the stored
            // value folded in where the mic block is built. The assertion that
            // matters is the WIRE below — a local re-check of a value this test
            // just wrote into a local would pass with `recording_start` deleted.
            let microphone = true.then_some(MicSelection {
                device_id: None,
                echo_cancellation,
            });

            let wire: serde_json::Value =
                serde_json::from_str(&keeper_recordings::recording::start_recording_request(
                    1,
                    &keeper_recordings::recording::SessionParams {
                        output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
                        display_id: None,
                        application: None,
                        system_audio: true,
                        microphone,
                        camera: None,
                        segment_mb: 500,
                        max_segment_seconds: 1800,
                        fps: 30,
                        codec: "h264".to_owned(),
                        scale_percent: 100,
                        audio_only: false,
                    },
                ))
                .expect("request is JSON");
            assert_eq!(wire["params"]["echoCancellation"], stored);
        }

        // A mic-off session carries no echo key at all, whatever is stored.
        let wire: serde_json::Value =
            serde_json::from_str(&keeper_recordings::recording::start_recording_request(
                2,
                &keeper_recordings::recording::SessionParams {
                    output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
                    display_id: None,
                    application: None,
                    system_audio: true,
                    microphone: None,
                    camera: None,
                    segment_mb: 500,
                    max_segment_seconds: 1800,
                    fps: 30,
                    codec: "h264".to_owned(),
                    scale_percent: 100,
                    audio_only: false,
                },
            ))
            .expect("request is JSON");
        assert!(wire["params"].get("echoCancellation").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_settings_read_carries_the_effective_path_template() {
        let dir = settings_temp_dir();
        assert_eq!(
            read_recording_settings(&dir, &no_profiles)
                .expect("fresh read")
                .path_template,
            DEFAULT_TEMPLATE,
            "an unset template must reach the UI as the documented default"
        );

        keeper_core::registry::set_recording_path_template(&dir, "{yyyy}/{mm}/{dd} {slug}")
            .expect("persist a template");
        assert_eq!(
            read_recording_settings(&dir, &no_profiles)
                .expect("read a stored template")
                .path_template,
            "{yyyy}/{mm}/{dd} {slug}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 40.2: `import_config_file` writes every `config.json` key verbatim
    /// and validates nothing, so the READ path has to survive a template that
    /// cannot parse — degrading to the default rather than failing the settings
    /// surface the user would have to use to repair it.
    #[test]
    fn an_unparseable_stored_template_degrades_to_the_default_on_read() {
        for stored in [
            "../escape",
            "/absolute/{yyyy}",
            "{week}",
            "{yyyy}/{slug}",
            "",
        ] {
            assert_eq!(
                resolve_path_template(Some(stored.to_owned())),
                DEFAULT_TEMPLATE,
                "{stored:?} must not survive as the effective template"
            );
        }
        assert_eq!(resolve_path_template(None), DEFAULT_TEMPLATE);
        // …and a template that DOES parse is honored verbatim.
        assert_eq!(
            resolve_path_template(Some("{yyyy}/rec-{slug} {HH}{MM}".to_owned())),
            "{yyyy}/rec-{slug} {HH}{MM}"
        );
    }

    /// Story 40.2: the whole point of putting the parse in the pre-write guard.
    /// A rejected template must leave the table byte-for-byte as it was — not
    /// the six unrelated rows that travelled in the same request either.
    #[test]
    fn recording_settings_set_rejects_a_bad_template_without_writing_anything() {
        let dir = settings_temp_dir();
        let before = read_recording_settings(&dir, &no_profiles).expect("baseline read");

        let mut request = before.clone();
        request.path_template = "../{yyyy}".to_owned();
        // Co-edited fields in the SAME request must not sneak through.
        request.fps = 60;
        request.segment_mb = 1000;

        let error = write_recording_settings(&dir, &request, false, &no_profiles)
            .expect_err("a template that cannot parse must be refused");
        assert_eq!(error.code, IpcErrorCode::RecordingTemplateInvalid);
        assert!(
            !error.retriable,
            "resubmitting it can only fail the same way"
        );
        assert_eq!(
            error.message, "a template cannot contain a \".\" or \"..\" folder",
            "the message is 40.1's own sentence, printed inline beside the field"
        );

        let after = read_recording_settings(&dir, &no_profiles).expect("post-rejection read");
        assert_eq!(after, before, "a rejected request must write NOTHING");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Story 40.2: a template that parses round-trips, and a BLANK one clears
    /// the key rather than storing an empty template — which is how "clearing
    /// the field restores the documented default" is delivered.
    #[test]
    fn recording_settings_set_round_trips_a_template_and_clears_a_blank_one() {
        let dir = settings_temp_dir();
        let mut request = read_recording_settings(&dir, &no_profiles).expect("baseline read");

        request.path_template = "{yyyy}/{mm}/rec-{slug}".to_owned();
        let effective = write_recording_settings(&dir, &request, false, &no_profiles)
            .expect("a valid template");
        assert_eq!(effective.path_template, "{yyyy}/{mm}/rec-{slug}");

        request.path_template = "   ".to_owned();
        let cleared = write_recording_settings(&dir, &request, false, &no_profiles)
            .expect("a blank template");
        assert_eq!(
            cleared.path_template, DEFAULT_TEMPLATE,
            "an emptied field restores the default, it does not store nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Story 41.2: the destination is one resolved decision --------------

    /// An enabled, recordings-flagged profile row rooted at `local`, with the
    /// default `recordings` subfolder Story 41.1 authored, on a disk that is
    /// always there. Story 41.7's rows add a volume with [`removable_row`].
    fn flagged_row(id: &str, name: &str, local: &str) -> DestinationProfileRow {
        DestinationProfileRow {
            id: id.to_owned(),
            name: name.to_owned(),
            local_path: PathBuf::from(local),
            // The root and the head spelled the same way the production join
            // spells them, because this fixture stands in for a real row.
            recordings: Some(RecordingsPlace {
                root: PathBuf::from(local).join("recordings"),
                subfolder: "recordings".to_owned(),
            }),
            enabled: true,
        }
    }

    /// The `tgdrive` fixture the matrix names, as a one-row table.
    fn tgdrive_table() -> DestinationProfileTable {
        Ok(vec![flagged_row("tgd", "tgdrive", "/Volumes/tg")])
    }

    /// The effective settings, read against a hand-built profile table so every
    /// degrade row is asserted on a machine with no `git` at all.
    fn read_with(dir: &Path, table: DestinationProfileTable) -> RecordingSettingsVm {
        read_recording_settings(dir, &|| table.clone())
            .expect("the destination read must never fail, whatever the profile answer is")
    }

    /// The plain-folder answer for `dir` — what every degrade must land on.
    fn plain_answer(dir: &Path) -> String {
        resolve_destination_dir(None, dir)
            .to_string_lossy()
            .into_owned()
    }

    /// A submitted VM choosing the synced folder `id`.
    fn profile_request(dir: &Path, id: Option<&str>) -> RecordingSettingsVm {
        let mut vm = settings_vm(dir, false);
        vm.destination_kind = RecordingDestinationKind::Profile;
        vm.destination_profile_id = id.map(str::to_owned);
        vm.destination_stands_in = false;
        vm
    }

    /// A submitted VM choosing the plain folder `folder`.
    fn folder_request(dir: &Path, folder: &str) -> RecordingSettingsVm {
        let mut vm = settings_vm(dir, false);
        vm.destination_kind = RecordingDestinationKind::Folder;
        vm.destination_profile_id = None;
        vm.destination_dir = folder.to_owned();
        vm.destination_stands_in = false;
        vm
    }

    /// Matrix rows 1 and 2: neither key set is today's default, and a plain folder
    /// carries no profile name — the surface stays exactly today's surface.
    #[test]
    fn destination_reads_the_folder_answer_with_no_profile_chosen() {
        let dir = settings_temp_dir();
        let fresh = read_with(&dir, Ok(Vec::new()));
        assert_eq!(fresh.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(fresh.destination_dir, plain_answer(&dir));
        assert!(Path::new(&fresh.destination_dir).is_absolute());
        assert_eq!(fresh.destination_profile_id, None);
        assert_eq!(fresh.destination_profile_name, None);

        keeper_core::registry::set_recording_destination_dir(&dir, "/Users/x/Recordings")
            .expect("persist a plain folder");
        let chosen = read_with(&dir, tgdrive_table());
        assert_eq!(chosen.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(chosen.destination_dir, "/Users/x/Recordings");
        assert_eq!(chosen.destination_profile_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix rows 3 and 4: a flagged profile resolves to `<local_path>/recordings`
    /// with its name, and a RENAME shows the new name against the same root —
    /// which is what makes storing the id rather than the path load-bearing.
    #[test]
    fn destination_resolves_a_flagged_profile_and_follows_its_rename() {
        let dir = settings_temp_dir();
        keeper_core::registry::set_recording_destination_profile(&dir, "tgd")
            .expect("choose the synced folder");

        let chosen = read_with(&dir, tgdrive_table());
        assert_eq!(chosen.destination_kind, RecordingDestinationKind::Profile);
        assert_eq!(chosen.destination_dir, "/Volumes/tg/recordings");
        assert_eq!(chosen.destination_profile_id.as_deref(), Some("tgd"));
        assert_eq!(chosen.destination_profile_name.as_deref(), Some("tgdrive"));

        let renamed = read_with(
            &dir,
            Ok(vec![flagged_row("tgd", "tg archive", "/Volumes/tg")]),
        );
        assert_eq!(
            renamed.destination_profile_name.as_deref(),
            Some("tg archive"),
            "the name is resolved from the id on every read, never cached"
        );
        assert_eq!(
            renamed.destination_dir, "/Volumes/tg/recordings",
            "a rename does not move the recordings"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix rows 5, 6 and 7: un-flagged behind our back, deleted, paused, and no
    /// engine at all each degrade to the plain-folder answer — and the read
    /// SUCCEEDS in every one of them. A machine with no `git` still records.
    #[test]
    fn destination_degrades_to_the_folder_answer_for_every_unusable_profile() {
        let dir = settings_temp_dir();
        keeper_core::registry::set_recording_destination_profile(&dir, "tgd")
            .expect("choose the synced folder");
        let plain = plain_answer(&dir);

        let mut unflagged = flagged_row("tgd", "tgdrive", "/Volumes/tg");
        unflagged.recordings = None;
        let mut paused = flagged_row("tgd", "tgdrive", "/Volumes/tg");
        paused.enabled = false;

        for (label, table, missed) in [
            (
                "un-flagged behind our back",
                Ok(vec![unflagged]),
                MissedDestination::NotHere,
            ),
            ("paused", Ok(vec![paused]), MissedDestination::NotHere),
            ("deleted", Ok(Vec::new()), MissedDestination::NotHere),
            (
                "not listed yet",
                Err("keeper does not see its drives yet".to_owned()),
                MissedDestination::NotListed,
            ),
        ] {
            assert_eq!(
                effective_recording_destination(&dir, &|| table.clone()).missed,
                Some(missed),
                "{label}: whoever records says it"
            );
            let degraded = read_with(&dir, table);
            assert_eq!(
                degraded.destination_kind,
                RecordingDestinationKind::Folder,
                "{label}: the surface must fall back to the folder card"
            );
            assert_eq!(
                degraded.destination_dir, plain,
                "{label}: the resolved root must be the plain-path answer"
            );
            assert_eq!(
                degraded.destination_profile_id, None,
                "{label}: a name or id beside a folder kind would be a half-truth"
            );
            assert_eq!(degraded.destination_profile_name, None, "{label}");
        }
        // The choice itself is NOT rewritten by a read: a profile that comes back
        // (a re-flagged folder, a remounted stick, an installed git) resolves again.
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("read the key"),
            Some("tgd".to_owned()),
            "a degraded read is a degrade, not a silent unchoosing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row: both keys set — only reachable through a hand-edited
    /// `config.json`, because the setter clears the loser. The profile wins,
    /// deterministically, and the folder row is left alone until the next write.
    #[test]
    fn destination_resolves_profile_first_when_both_keys_are_set() {
        let dir = settings_temp_dir();
        keeper_core::registry::set_recording_destination_dir(&dir, "/Users/x/Recordings")
            .expect("hand-edited folder row");
        keeper_core::registry::set_recording_destination_profile(&dir, "tgd")
            .expect("hand-edited profile row");

        let resolved = read_with(&dir, tgdrive_table());
        assert_eq!(resolved.destination_kind, RecordingDestinationKind::Profile);
        assert_eq!(resolved.destination_dir, "/Volumes/tg/recordings");
        assert_eq!(
            resolved.destination_profile_name.as_deref(),
            Some("tgdrive")
        );

        // And the next write settles it: one key in force, the other cleared.
        let request = folder_request(&dir, "/Users/x/Recordings");
        write_recording_settings(&dir, &request, false, &|| tgdrive_table())
            .expect("a folder outside every synced tree is accepted");
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            None,
            "the next write clears the loser"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One refusal row: what it is called, the profile id submitted, the profile
    /// table the read sees, the fragments the message must contain, and whether
    /// the refusal is retriable. Named because five-tuples are what
    /// `clippy::type_complexity` is for.
    type RefusalCase = (
        &'static str,
        Option<&'static str>,
        DestinationProfileTable,
        Vec<&'static str>,
        bool,
    );

    /// Matrix rows: a profile id that is unknown, paused, not recordings-flagged,
    /// missing, or unverifiable is REFUSED — each naming what it lacks — and
    /// nothing at all is written.
    #[test]
    fn settings_set_refuses_a_profile_that_cannot_hold_recordings() {
        let dir = settings_temp_dir();
        let before = read_with(&dir, tgdrive_table());

        let mut unflagged = flagged_row("tgd", "tgdrive", "/Volumes/tg");
        unflagged.recordings = None;
        let mut paused = flagged_row("tgd", "tgdrive", "/Volumes/tg");
        paused.enabled = false;

        let cases: Vec<RefusalCase> = vec![
            (
                "not recordings-flagged",
                Some("tgd"),
                Ok(vec![unflagged]),
                vec!["tgdrive", "doesn't hold recordings"],
                false,
            ),
            (
                "paused",
                Some("tgd"),
                Ok(vec![paused]),
                vec!["tgdrive", "paused"],
                false,
            ),
            (
                "unknown id",
                Some("nope"),
                tgdrive_table(),
                vec!["not set up on this machine"],
                false,
            ),
            (
                "no id at all",
                None,
                tgdrive_table(),
                vec!["no synced folder was chosen"],
                false,
            ),
            (
                "unverifiable (not listed yet)",
                Some("tgd"),
                Err("keeper does not see its drives yet".to_owned()),
                vec!["doesn't see its synced folders yet"],
                true,
            ),
        ];
        for (label, id, table, expected, retriable) in cases {
            let request = profile_request(&dir, id);
            let error = write_recording_settings(&dir, &request, false, &|| table.clone())
                .expect_err(label);
            assert_eq!(
                error.code,
                IpcErrorCode::RecordingDestinationRefused,
                "{label}: the surface needs a code it can point at a control with"
            );
            assert_eq!(
                error.retriable, retriable,
                "{label}: only an unreadable engine can succeed on a retry"
            );
            for fragment in expected {
                assert!(
                    error.message.contains(fragment),
                    "{label}: the refusal must say {fragment:?}, got {:?}",
                    error.message
                );
            }
            assert_eq!(
                read_with(&dir, tgdrive_table()),
                before,
                "{label}: a refused request must write NOTHING"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row "ambiguous plain folder": a folder inside `tgdrive`'s tree that
    /// is not its recordings root is refused, and the refusal NAMES tgdrive —
    /// otherwise the user is told no with no way to find out why.
    #[test]
    fn settings_set_refuses_a_folder_inside_a_synced_tree_naming_the_profile() {
        let dir = settings_temp_dir();
        let before = read_with(&dir, tgdrive_table());

        let request = folder_request(&dir, "/Volumes/tg/inbox");
        let error = write_recording_settings(&dir, &request, false, &|| tgdrive_table())
            .expect_err("a folder inside a synced tree is the ambiguous case");
        assert_eq!(error.code, IpcErrorCode::RecordingDestinationRefused);
        assert!(
            !error.retriable,
            "resubmitting it can only fail the same way"
        );
        assert!(
            error.message.contains("tgdrive"),
            "the refusal must name the synced folder it would have collided with, got {:?}",
            error.message
        );
        assert!(
            error
                .message
                .contains("choose the synced folder \"tgdrive\" itself"),
            "a flagged collision must offer the choice that carries the consequence, got {:?}",
            error.message
        );
        assert_eq!(
            read_with(&dir, tgdrive_table()),
            before,
            "a refused request must write NOTHING"
        );

        // The same collision with a folder that does NOT hold recordings cannot
        // offer that choice, so it names the other way out instead.
        let mut unflagged = flagged_row("work", "work notes", "/Users/x/work");
        unflagged.recordings = None;
        let table = Ok(vec![unflagged]);
        let inside = folder_request(&dir, "/Users/x/work/screencasts");
        let error = write_recording_settings(&dir, &inside, false, &|| table.clone())
            .expect_err("an un-flagged synced folder still commits by accident");
        assert!(
            error.message.contains("work notes"),
            "it must still name the folder, got {:?}",
            error.message
        );
        assert!(
            error.message.contains("choose a folder outside it"),
            "with nothing to choose instead, the way out is named, got {:?}",
            error.message
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix row "the unambiguous exception": a plain folder that IS a profile's
    /// recordings root is the same place as the profile choice, and only the
    /// profile choice carries the consequence — so the submission is NORMALISED,
    /// with the folder key cleared.
    #[test]
    fn settings_set_normalises_a_recordings_root_to_the_profile_choice() {
        let dir = settings_temp_dir();
        let request = folder_request(&dir, "/Volumes/tg/recordings");

        let effective = write_recording_settings(&dir, &request, false, &|| tgdrive_table())
            .expect("the same place, said the other way, is not a refusal");
        assert_eq!(
            effective.destination_kind,
            RecordingDestinationKind::Profile
        );
        assert_eq!(effective.destination_profile_id.as_deref(), Some("tgd"));
        assert_eq!(
            effective.destination_profile_name.as_deref(),
            Some("tgdrive")
        );
        assert_eq!(effective.destination_dir, "/Volumes/tg/recordings");
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            Some("tgd".to_owned()),
            "the PROFILE choice is what is persisted"
        );
        assert_eq!(
            keeper_core::registry::get_recording_destination_dir(&dir).expect("folder key"),
            None,
            "and the folder key is cleared, so exactly one is in force"
        );
        // A trailing separator is the same folder: `Path` compares components.
        let with_slash = folder_request(&dir, "/Volumes/tg/recordings/");
        let again = write_recording_settings(&dir, &with_slash, false, &|| tgdrive_table())
            .expect("a trailing separator names the same place");
        assert_eq!(again.destination_kind, RecordingDestinationKind::Profile);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix rows "plain folder outside every profile" and the invariant that
    /// binds the two keys: whichever is written, the other is cleared, and a blank
    /// folder submission clears the key back to the DEFAULT answer.
    #[test]
    fn settings_set_keeps_exactly_one_destination_key_in_force() {
        let dir = settings_temp_dir();

        let outside = folder_request(&dir, "/Users/x/Recordings");
        let stored = write_recording_settings(&dir, &outside, false, &|| tgdrive_table())
            .expect("a folder outside every synced tree is accepted");
        assert_eq!(stored.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(stored.destination_dir, "/Users/x/Recordings");
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            None
        );

        let synced = profile_request(&dir, Some("tgd"));
        let chosen = write_recording_settings(&dir, &synced, false, &|| tgdrive_table())
            .expect("a flagged, enabled profile is accepted");
        assert_eq!(chosen.destination_kind, RecordingDestinationKind::Profile);
        assert_eq!(
            keeper_core::registry::get_recording_destination_dir(&dir).expect("folder key"),
            None,
            "choosing a synced folder clears the plain folder"
        );
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            Some("tgd".to_owned())
        );

        // Blank clears BOTH keys, which is how a surface says "no opinion, use the
        // default". What that default IS then depends on the machine, and both
        // answers are asserted here: with one flagged synced folder it resolves to
        // that folder (nothing written), and with none it is `~/Movies/keeper`.
        let blank = folder_request(&dir, "   ");
        let cleared = write_recording_settings(&dir, &blank, false, &|| tgdrive_table())
            .expect("a blank folder is not a refusal");
        assert_eq!(
            keeper_core::registry::get_recording_destination_dir(&dir).expect("folder key"),
            None
        );
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            None,
            "a blank submission leaves NEITHER key in force"
        );
        assert_eq!(
            cleared.destination_kind,
            RecordingDestinationKind::Profile,
            "with one flagged synced folder, no opinion resolves to it"
        );
        assert_eq!(cleared.destination_dir, "/Volumes/tg/recordings");
        assert_eq!(
            read_with(&dir, Ok(Vec::new())).destination_dir,
            plain_answer(&dir),
            "and on a machine with no flagged folder the same cleared state is today's default"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A machine with no usable `git` must still be able to choose a plain folder:
    /// the collision check is skipped out loud rather than becoming a refusal.
    #[test]
    fn settings_set_accepts_a_plain_folder_with_no_engine_to_check_against() {
        let dir = settings_temp_dir();
        let request = folder_request(&dir, "/Users/x/Recordings");
        let stored = write_recording_settings(&dir, &request, false, &|| {
            Err("git is not available on this machine".to_owned())
        })
        .expect("capture never degrades because sync is unavailable");
        assert_eq!(stored.destination_dir, "/Users/x/Recordings");
        assert_eq!(stored.destination_kind, RecordingDestinationKind::Folder);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Matrix rows "default when exactly one flagged profile exists" and "no
    /// flagged profile": with NEITHER key set, the one folder that says it holds
    /// recordings IS the destination — and nothing is persisted, so the first
    /// explicit choice still writes as usual. Ambiguity is not a default, and a
    /// paused folder is not one either.
    #[test]
    fn destination_defaults_to_the_only_folder_that_holds_recordings() {
        let dir = settings_temp_dir();

        // Exactly one flagged folder, beside decoys that are not destinations.
        let mut unflagged = flagged_row("work", "work notes", "/Users/x/work");
        unflagged.recordings = None;
        let mut paused = flagged_row("old", "old stick", "/Volumes/old");
        paused.enabled = false;
        let one = Ok(vec![
            unflagged,
            flagged_row("tgd", "tgdrive", "/Volumes/tg"),
            paused,
        ]);

        let defaulted = read_with(&dir, one);
        assert_eq!(
            defaulted.destination_kind,
            RecordingDestinationKind::Profile
        );
        assert_eq!(defaulted.destination_dir, "/Volumes/tg/recordings");
        assert_eq!(defaulted.destination_profile_id.as_deref(), Some("tgd"));
        assert_eq!(
            defaulted.destination_profile_name.as_deref(),
            Some("tgdrive")
        );
        // The whole point: a READ persists nothing. Opening a pane must never
        // redirect anyone's recordings to a remote.
        assert_eq!(
            keeper_core::registry::get_recording_destination_profile(&dir).expect("profile key"),
            None,
            "the default is resolved, never written"
        );
        assert_eq!(
            keeper_core::registry::get_recording_destination_dir(&dir).expect("folder key"),
            None
        );

        // Two flagged folders: no default. Choosing between them here would be a
        // coin toss with a push at the end of it.
        let two = Ok(vec![
            flagged_row("tgd", "tgdrive", "/Volumes/tg"),
            flagged_row("arc", "archive", "/Volumes/arc"),
        ]);
        let ambiguous = read_with(&dir, two);
        assert_eq!(ambiguous.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(ambiguous.destination_dir, plain_answer(&dir));
        assert_eq!(ambiguous.destination_profile_name, None);

        // One flagged folder, paused: not a destination, so not a default either.
        let mut only_paused = flagged_row("tgd", "tgdrive", "/Volumes/tg");
        only_paused.enabled = false;
        let asleep = read_with(&dir, Ok(vec![only_paused]));
        assert_eq!(asleep.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(asleep.destination_dir, plain_answer(&dir));

        // No engine at all is no default, and still not an error.
        let no_engine = read_with(&dir, Err("no sync engine is open".to_owned()));
        assert_eq!(no_engine.destination_kind, RecordingDestinationKind::Folder);
        assert_eq!(no_engine.destination_dir, plain_answer(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The picker's source: flagged AND enabled only, with the root RESOLVED here
    /// so no surface joins a local path and a subfolder. No engine ⇒ an empty
    /// list, never an error, so the card falls back to today's behaviour.
    ///
    /// Story 46.10: the row also carries the HEAD the root was joined from, and a
    /// multi-segment one is carried verbatim — the Destination card shows and
    /// edits it, so a truncated or re-normalised head would be a value the card
    /// could not echo back to `sync_profile_save`.
    #[test]
    fn destination_profiles_lists_only_the_folders_that_hold_recordings() {
        let mut unflagged = flagged_row("work", "work notes", "/Users/x/work");
        unflagged.recordings = None;
        let mut paused = flagged_row("old", "old stick", "/Volumes/old");
        paused.enabled = false;
        let mut nested = flagged_row("nest", "nested", "/Volumes/nest");
        nested.recordings = Some(RecordingsPlace {
            root: PathBuf::from("/Volumes/nest/40-media/recordings"),
            subfolder: "40-media/recordings".to_owned(),
        });
        let table = Ok(vec![
            flagged_row("tgd", "tgdrive", "/Volumes/tg"),
            unflagged,
            paused,
            nested,
        ]);

        let offered = destination_profile_vms(&table);
        assert_eq!(offered.len(), 2, "only two folders hold recordings");
        assert_eq!(offered[0].id, "tgd");
        assert_eq!(offered[0].name, "tgdrive");
        assert_eq!(offered[0].recordings_root, "/Volumes/tg/recordings");
        assert_eq!(
            offered[0].subfolder, "recordings",
            "the head the root was composed from, beside it"
        );
        assert_eq!(
            offered[1].recordings_root, "/Volumes/nest/40-media/recordings",
            "a nested head resolves to a nested root"
        );
        assert_eq!(
            offered[1].subfolder, "40-media/recordings",
            "a multi-segment head is carried whole, not reduced to its last part"
        );

        assert!(
            destination_profile_vms(&Err("git is not available".to_owned())).is_empty(),
            "no engine offers no profiles, and is never an error"
        );
    }

    /// The collision rule: deepest enabled folder wins (a profile inside another
    /// profile's folder is the repository the file belongs to), and a paused folder
    /// is not a collision at all.
    #[test]
    fn the_enclosing_profile_is_the_deepest_enabled_one() {
        let outer = flagged_row("outer", "outer", "/Volumes/tg");
        let inner = flagged_row("inner", "inner", "/Volumes/tg/nested");
        let mut paused = flagged_row("paused", "paused", "/Volumes/paused");
        paused.enabled = false;
        let rows = vec![outer, inner, paused];

        assert_eq!(
            enclosing_destination_profile(&rows, Path::new("/Volumes/tg/nested/x"))
                .map(|row| row.id.as_str()),
            Some("inner")
        );
        assert_eq!(
            enclosing_destination_profile(&rows, Path::new("/Volumes/tg/x"))
                .map(|row| row.id.as_str()),
            Some("outer")
        );
        assert_eq!(
            enclosing_destination_profile(&rows, Path::new("/Volumes/paused/x")).map(|row| &row.id),
            None,
            "a paused folder is neither a destination nor a collision"
        );
        assert_eq!(
            enclosing_destination_profile(&rows, Path::new("/Users/x/Recordings"))
                .map(|row| &row.id),
            None
        );
    }

    /// The card read the settings before the drives were listed, and the person changes the
    /// frame rate later. The folder it hands back is nobody's choice. One that they pick is.
    #[test]
    fn a_folder_that_stands_in_for_the_drive_is_never_saved_as_the_choice() {
        let dir = settings_temp_dir();
        keeper_core::registry::set_recording_destination_profile(&dir, "tgd").expect("chosen");
        let mut early = read_with(&dir, Err("not yet".to_owned()));
        assert!(early.destination_stands_in);
        early.fps = 15;
        let saved = write_recording_settings(&dir, &early, false, &|| tgdrive_table());
        let saved = saved.expect("saved");
        assert_eq!(saved.fps, 15);
        assert_eq!(saved.destination_kind, RecordingDestinationKind::Profile);
        assert_eq!(saved.destination_profile_id.as_deref(), Some("tgd"));
        assert!(!saved.destination_stands_in);

        early.destination_stands_in = false;
        early.destination_dir = "/Users/x/Recordings".to_owned();
        let saved = write_recording_settings(&dir, &early, false, &|| tgdrive_table());
        assert_eq!(saved.expect("saved").destination_dir, "/Users/x/Recordings");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
