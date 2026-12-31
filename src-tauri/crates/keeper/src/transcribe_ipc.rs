//! The transcription command surface (Epic 87, AD-339–AD-350): a call site
//! over `keeper_core::transcription`.
//!
//! Registered on every target in the shared handler list. The engine is a
//! port: on macOS the FluidAudio worker in `transcribe_macos`, everywhere else
//! [`AbsentEngine`], which answers `Unsupported` — so the frontend never
//! special-cases a call, it reads `CapabilitiesVm.transcription`.
//!
//! # One job at a time
//!
//! Transcription jobs (a Files action, "Transcribe a file…", or the automatic
//! job a finished recording enqueues) share ONE worker thread and run in the
//! order they were asked for: the engine serializes its calls anyway, and two
//! jobs interleaving would only make both slower. A job started from the
//! surface streams [`TranscriptionProgressVm`] over its channel — heartbeats,
//! then exactly one terminal `done`/`failed`/`cancelled` batch — the
//! `export_start` shape. An automatic job has no channel; its progress is
//! logged.
//!
//! # The voices drive
//!
//! The bank and dictionary a transcript uses live in the enabled drive that
//! keeps voices and contains the media; media outside every such drive uses the
//! first enabled one; with none, speakers stay unknown and naming one is
//! refused with a sentence (AD-342).
//!
//! # Writes
//!
//! Every file this module writes — the transcript, its markdown twin, each
//! bank file — is written to a sibling temporary and renamed over the target,
//! so a synced drive never carries a torn file. Bank edits are planned by the
//! core (`BankPlan`) and only executed here: writes first, then deletes.
//!
//! The models are fetched from the account's config repository by
//! `account_ipc` (AD-341); this module only holds the state of that fetch.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files_api::recording::{DOCUMENT, MANIFEST};
use keeper_hq_client::arrivals::Ended;
use keeper_recordings::recording::SessionManifest;
use keeper_recordings::transcription::dictionary::{
    plan_accept_suggestion, plan_delete_term, plan_save_term,
};
use keeper_recordings::transcription::hear::{hear, write_up, Watch};
use keeper_recordings::transcription::media::transcript_media as media_of;
use keeper_recordings::transcription::model::SELF_SPEAKER_ID;
use keeper_recordings::transcription::models::{self as model_files, MODELS_TOML};
use keeper_recordings::transcription::plan::{
    existing_transcript, is_session_folder, SESSION_TRANSCRIPT_JSON, SESSION_TRANSCRIPT_MD,
};
use keeper_recordings::transcription::progress::{Estimate, PartLoad};
use keeper_recordings::transcription::render;
use keeper_recordings::transcription::vm::{
    CorrectionResultVm, DictionaryTermVm, ModelChoiceVm, ModelDefaultsVm, ModelsState,
    ModelsStateVm, PersonVm, TranscriptMediaVm, TranscriptVm, TranscriptWrittenVm,
    TranscriptionModelsVm, TranscriptionPhase, TranscriptionProgressVm, TranscriptionStatusVm,
    VoicesDriveVm,
};
use keeper_recordings::transcription::{
    add_speaker, assign_speaker, edit_utterance, insert_utterance_after, merge_speakers,
    plan_for_file, plan_for_session, reassign_utterance, rename_speaker_label, split_utterance,
    transcript_source, wav_bytes, wav_samples, AsrOutput, AudioTrackInfo, Bank, BankError,
    BankPlan, DiarOutput, EngineError, EngineUnavailable, ModelSet, Naming, Person, SampleSource,
    SourceKind, SpeechEngine, TrackOrigin, TrackSelect, Transcript, TranscriptionLanguage,
    VoiceSample,
};
use keeper_recordings::voice::turn_models::TurnFetch;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use crate::ipc::{to_ipc_error, AppState};
use crate::transcribe_arrivals::{self as arrivals, Arriving};

/// Where the hydrated models live inside the data directory (AD-341).
const MODELS_DIR: &str = "models";

// ---------------------------------------------------------------------------
// The engine port, per target
// ---------------------------------------------------------------------------

/// The engine of a build that has none, or whose engine could not start:
/// every call answers the one sentence `Unsupported` carries.
struct AbsentEngine;

impl AbsentEngine {
    fn refused<T>() -> Result<T, EngineError> {
        Err(EngineError(EngineUnavailable::Unsupported.sentence()))
    }
}

impl SpeechEngine for AbsentEngine {
    fn availability(&self) -> Result<(), EngineUnavailable> {
        Err(EngineUnavailable::Unsupported)
    }
    fn load(&self, _models_root: &Path, _set: &ModelSet) -> Result<(), EngineError> {
        Self::refused()
    }
    fn audio_tracks(&self, _media: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
        Self::refused()
    }
    fn decode(
        &self,
        _media: &Path,
        _track: TrackSelect,
        _range: Option<(f64, f64)>,
    ) -> Result<Vec<f32>, EngineError> {
        Self::refused()
    }
    fn transcribe(
        &self,
        _samples: &[f32],
        _language: TranscriptionLanguage,
    ) -> Result<AsrOutput, EngineError> {
        Self::refused()
    }
    fn diarize(&self, _samples: &[f32]) -> Result<DiarOutput, EngineError> {
        Self::refused()
    }
    fn embed(&self, _samples: &[f32]) -> Result<Option<Vec<f32>>, EngineError> {
        Self::refused()
    }
}

/// The Mac's engine: one FluidAudio worker for the process. A worker that
/// cannot start leaves the Mac without transcription, said at error level.
#[cfg(target_os = "macos")]
fn platform_engine() -> Arc<dyn SpeechEngine> {
    static ENGINE: LazyLock<Arc<dyn SpeechEngine>> =
        LazyLock::new(|| match crate::transcribe_macos::MacSpeechEngine::new() {
            Ok(engine) => Arc::new(engine),
            Err(error) => {
                tracing::error!(%error, "transcription: the engine could not start");
                Arc::new(AbsentEngine)
            }
        });
    Arc::clone(&ENGINE)
}

#[cfg(not(target_os = "macos"))]
fn platform_engine() -> Arc<dyn SpeechEngine> {
    static ENGINE: LazyLock<Arc<dyn SpeechEngine>> = LazyLock::new(|| Arc::new(AbsentEngine));
    Arc::clone(&ENGINE)
}

/// Whether this machine can transcribe, asked once: the probe spawns
/// `sw_vers` on the Mac and the answer cannot change while keeper runs.
static AVAILABILITY: LazyLock<Result<(), EngineUnavailable>> =
    LazyLock::new(|| platform_engine().availability());

fn availability() -> &'static Result<(), EngineUnavailable> {
    &AVAILABILITY
}

/// `CapabilitiesVm.transcription` (AD-349).
pub fn transcription_supported() -> bool {
    availability().is_ok()
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A refusal whose sentence is the whole point, in the house envelope.
pub(crate) fn refused(message: impl Into<String>) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: message.into(),
        account_id: None,
        retriable: false,
    }
}

fn unsupported(reason: &EngineUnavailable) -> IpcError {
    IpcError {
        code: IpcErrorCode::Unsupported,
        message: reason.sentence(),
        account_id: None,
        retriable: false,
    }
}

pub(crate) fn data_dir(platform: &dyn Platform) -> Result<PathBuf, IpcError> {
    platform.data_dir().map_err(to_ipc_error)
}

/// `<data_dir>/models`, where every hydration group lands.
pub(crate) fn models_root(data_dir: &Path) -> PathBuf {
    data_dir.join(MODELS_DIR)
}

/// The model set the hydrated `models.toml` names, or the default set when
/// there is none yet. A file that does not parse is refused, not guessed at.
pub(crate) fn repo_model_set(models_root: &Path) -> Result<ModelSet, String> {
    match std::fs::read_to_string(models_root.join(MODELS_TOML)) {
        Ok(raw) => ModelSet::from_toml(&raw).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ModelSet::default()),
        Err(error) => Err(format!("{MODELS_TOML} could not be read: {error}")),
    }
}

/// The set transcription loads: the repository's, with the models picked in
/// Settings in place. A pick that is not complete here is refused with its
/// sentence, never swapped for the repository's.
fn model_set(data_dir: &Path) -> Result<ModelSet, String> {
    let root = models_root(data_dir);
    let repo = repo_model_set(&root)?;
    let (asr, diarizer) =
        registry::get_transcription_models(data_dir).map_err(|error| error.to_string())?;
    model_files::choose(&root, repo, &asr, &diarizer).map_err(|refused| refused.0)
}

/// The embedding model the bank is read under right now. A speaker model
/// picked in Settings that is not here is refused with its sentence, never
/// read as the repository's bank.
fn embedding_model(data_dir: &Path) -> Result<String, String> {
    let root = models_root(data_dir);
    let (_, diarizer) =
        registry::get_transcription_models(data_dir).map_err(|error| error.to_string())?;
    model_files::bank_embedding(&root, repo_model_set(&root).unwrap_or_default(), &diarizer)
        .map_err(|refused| refused.0)
}

/// Load the models into the engine, refusing a set that is not all here or
/// that a hydration is part-way through replacing (it removes the completion
/// marker before its first change and writes it back last).
fn load_models(engine: &dyn SpeechEngine, data_dir: &Path) -> Result<ModelSet, String> {
    let root = models_root(data_dir);
    let set = model_set(data_dir)?;
    let missing = model_files::missing(&root, &set);
    if !missing.is_empty() {
        return Err(EngineUnavailable::ModelsMissing { missing }.sentence());
    }
    if keeper_settings::models::ready_digest(&root, model_files::TRANSCRIPTION_GROUP).is_none() {
        return Err(MODELS_UPDATING.to_owned());
    }
    engine
        .load(&root, &set)
        .map_err(|error| error.to_string())?;
    Ok(set)
}

/// S2's readiness: every file of the set is here and it is what the
/// organisation's active model set names now.
fn models_ready(data_dir: &Path) -> bool {
    let root = models_root(data_dir);
    let active = crate::org_models::active();
    model_set(data_dir).is_ok_and(|set| model_files::missing(&root, &set).is_empty())
        && crate::org_models::models_current(
            active.as_ref(),
            &root,
            &transcription_group(data_dir, active.as_ref()),
        )
}

/// Transcription's hydration group as the active model set and the turn
/// model picks name it now: every folder but the turn models'.
fn transcription_group(
    data_dir: &Path,
    active: Option<&keeper_settings::models::ActiveSet>,
) -> model_files::FetchGroup {
    let paths = crate::org_models::set_paths(active);
    let repo = crate::org_models::repo_set(active);
    let (vad, smart_turn) = registry::get_turn_models(data_dir).unwrap_or_default();
    model_files::transcription_group(&paths, &repo, &vad, &smart_turn)
}

/// A fresh staging name beside a target: the house shape keeper-sync never
/// commits, and one per write, so two writers to one target never rename
/// each other's half-written file.
fn staging_path(parent: &Path) -> PathBuf {
    parent.join(format!(".keeper.{}.tmp", ulid::Ulid::new()))
}

/// Write `bytes` beside `path` and rename it over: a reader — or a sync —
/// sees the old file or the new one, never a torn one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let temp = staging_path(parent);
    if let Err(error) = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path)) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

/// A bank-relative, `/`-separated path under `root`, refusing anything that
/// could leave it. The core only ever plans plain segments; this is the
/// executor not trusting a planner it did not write.
fn bank_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let relative = Path::new(rel);
    if rel.is_empty()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(format!("the voices bank refused the path {rel:?}"));
    }
    Ok(root.join(relative))
}

/// Execute a bank edit the core planned: every write, then every delete.
pub(crate) fn execute_plan(root: &Path, plan: &BankPlan) -> Result<(), String> {
    for write in &plan.writes {
        let path = bank_path(root, &write.rel_path)?;
        write_atomic(&path, &write.bytes)
            .map_err(|error| format!("{} could not be written: {error}", write.rel_path))?;
    }
    for delete in &plan.deletes {
        let path = bank_path(root, &delete.rel_path)?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("{} could not be removed: {error}", delete.rel_path));
            }
        }
    }
    Ok(())
}

pub(crate) fn read_transcript(path: &Path) -> Result<Transcript, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    Transcript::from_json(&raw).map_err(|error| error.to_string())
}

/// The markdown twin of a transcript's JSON (AD-344).
fn markdown_path(json: &Path) -> PathBuf {
    let name = json
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    json.with_file_name(format!("{stem}.md"))
}

/// JSON first — it is the source of truth — then the markdown re-rendered.
/// Once the JSON has landed, every open block and viewer of it hears so.
fn write_transcript(json: &Path, md: &Path, transcript: &Transcript) -> Result<(), String> {
    let body = transcript.to_json().map_err(|error| error.to_string())?;
    write_atomic(json, body.as_bytes())
        .map_err(|error| format!("{} could not be written: {error}", json.display()))?;
    announce_written(json);
    write_atomic(md, render::markdown(transcript).as_bytes())
        .map_err(|error| format!("{} could not be written: {error}", md.display()))
}

/// The event every transcript write is announced on (AD-357), carrying the
/// transcript's absolute path: the one key a media block or a viewer
/// filters on, so a correction does not make every open block re-read a
/// transcript it does not show.
pub const TRANSCRIPT_WRITTEN_EVENT: &str = "keeper://transcript-written";

/// The handle the event is emitted through, set once from `lib.rs`'s setup.
static APP: OnceLock<AppHandle> = OnceLock::new();

/// Keep the app handle (`lib.rs` setup). Write-once.
pub fn install(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// The app, once it is set up.
pub(crate) fn app() -> Option<&'static AppHandle> {
    APP.get()
}

/// Say that the transcript at `json` was written — a job's result, a
/// correction, an assignment, or a redo's fresh file. Before setup there is
/// no window to tell.
fn announce_written(json: &Path) {
    let Some(app) = APP.get() else {
        return;
    };
    let written = TranscriptWrittenVm {
        path: json.to_string_lossy().into_owned(),
    };
    if let Err(error) = app.emit(TRANSCRIPT_WRITTEN_EVENT, written) {
        tracing::warn!(%error, "transcription: the write could not be announced");
    }
}

fn now_stamp() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

// ---------------------------------------------------------------------------
// Voices drives
// ---------------------------------------------------------------------------

/// A drive that keeps voices, resolved.
pub(crate) struct VoicesDrive {
    pub(crate) profile_id: String,
    pub(crate) name: String,
    pub(crate) local_path: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) subfolder: String,
}

impl VoicesDrive {
    /// A `keeper-files` drive with a `voices` role (119.4), its folder joined
    /// onto the drive's through `keeper_paths` only.
    fn of_held(held: &crate::files_drives::HeldDrive) -> Option<Self> {
        let subfolder = held.roles.get(keeper_files_api::roles::VOICES)?.to_owned();
        if subfolder.is_empty() {
            return None;
        }
        let root = if held.folder.is_dir() {
            keeper_paths::landing(&held.folder, &subfolder)
                .and_then(|_| keeper_paths::lexical_join(&held.folder, &subfolder))
        } else {
            keeper_paths::lexical_join(&held.folder, &subfolder)
        };
        let root = match root {
            Ok(root) => root,
            Err(refusal) => {
                tracing::warn!(drive = %held.drive, ?refusal, "transcription: a drive's voices folder is refused");
                return None;
            }
        };
        Some(Self {
            profile_id: held.id(),
            name: held.drive.clone(),
            local_path: held.folder.clone(),
            root,
            subfolder,
        })
    }
}

/// Every held drive that keeps voices.
fn voices_drives(_platform: &Arc<dyn Platform>) -> Vec<VoicesDrive> {
    voices_drives_of_held(&crate::files_drives::held())
}

/// The voices drives among `held`, in its order.
pub(crate) fn voices_drives_of_held(held: &[crate::files_drives::HeldDrive]) -> Vec<VoicesDrive> {
    held.iter().filter_map(VoicesDrive::of_held).collect()
}

/// The contract's rule: the deepest voices drive containing `path`, else the
/// first voices drive, else none.
pub(crate) fn drive_for_path(drives: Vec<VoicesDrive>, path: &Path) -> Option<VoicesDrive> {
    let containing = drives
        .iter()
        .enumerate()
        .filter(|(_, drive)| path.starts_with(&drive.local_path))
        .max_by_key(|(_, drive)| drive.local_path.components().count())
        .map(|(index, _)| index);
    let index = containing.unwrap_or(0);
    drives.into_iter().nth(index)
}

/// The drive whose voices the recording or the transcript at `path` is matched against and
/// teaches: [`drive_for_path`] of every voices drive, and for a recording another program
/// made only of those of its own domain.
fn voices_for(platform: &Arc<dyn Platform>, path: &Path) -> Option<VoicesDrive> {
    let voices = if is_from_elsewhere(path) {
        voices_of_its_domain(&crate::files_drives::held(), path)
    } else {
        voices_drives(platform)
    };
    drive_for_path(voices, path)
}

/// Whether `path` is the folder of a recording another program made, or a file in one. A
/// transcript whose recording was taken back is still of one: its folder has no manifest.
fn is_from_elsewhere(path: &Path) -> bool {
    let folder = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let has = |name: &str| folder.join(name).is_file();
    let transcript = path
        .file_name()
        .is_some_and(|name| is_transcript_name(&name.to_string_lossy()));
    !has(MANIFEST) && (has(DOCUMENT) || transcript)
}

/// The voices drives of the domain `target` lies in, and none when it lies in no
/// drive: whom keeper knows from another domain is not named in a recording it was
/// handed (INV-1 of the graph's modules).
fn voices_of_its_domain(
    held: &[crate::files_drives::HeldDrive],
    target: &Path,
) -> Vec<VoicesDrive> {
    let Some((own, _)) = crate::files_drives::locate_in(held, target) else {
        return Vec::new();
    };
    let of_domain: Vec<_> = held
        .iter()
        .filter(|drive| drive.domain == own.domain)
        .cloned()
        .collect();
    voices_drives_of_held(&of_domain)
}

fn drive_by_id(platform: &Arc<dyn Platform>, profile_id: &str) -> Result<VoicesDrive, IpcError> {
    voices_drives(platform)
        .into_iter()
        .find(|drive| drive.profile_id == profile_id)
        .ok_or_else(|| refused("That drive does not keep voices (or is paused)."))
}

const NO_VOICES_IN_ITS_DOMAIN: &str = "This recording came from another program, and no drive \
     beside it keeps voices. Turn on \u{201c}This folder keeps voices\u{201d} for its own drive in \
     Settings \u{2192} Sync to name speakers.";

const NO_VOICES_DRIVE: &str = "No drive keeps voices yet. Turn on \u{201c}This folder keeps \
     voices\u{201d} for a synced folder in Settings \u{2192} Sync to name speakers.";

// ---------------------------------------------------------------------------
// Models state
// ---------------------------------------------------------------------------

/// What the last models fetch left behind. `Idle` means "look at the disk".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fetch {
    Idle,
    Fetching,
    Failed(String),
    NoAccount,
}

static FETCH: Mutex<Fetch> = Mutex::new(Fetch::Idle);

const NO_ACCOUNT: &str = "The transcription models come from your organisation's agents \
     server. Pair this device with it in Settings \u{2192} Agents & voice to fetch them.";

const MODELS_UPDATING: &str = "The transcription models on this Mac are not the ones your \
     organisation publishes now; keeper brings them up to date at the next fetch.";

fn models_vm(data_dir: &Path) -> ModelsStateVm {
    let root = models_root(data_dir);
    let missing = match model_set(data_dir) {
        Ok(set) => model_files::missing(&root, &set),
        Err(sentence) => {
            return ModelsStateVm {
                state: ModelsState::Failed,
                sentence,
                missing: Vec::new(),
                version: None,
            }
        }
    };
    let active = crate::org_models::active();
    let current = missing.is_empty()
        && crate::org_models::models_current(
            active.as_ref(),
            &root,
            &transcription_group(data_dir, active.as_ref()),
        );
    let mut vm = models_state(
        missing,
        current,
        lock(&FETCH).clone(),
        crate::org_models::has_server(),
    );
    if vm.state == ModelsState::Ready {
        vm.version =
            keeper_settings::models::ready_version(&root, model_files::TRANSCRIPTION_GROUP);
    }
    vm
}

/// Readiness first: a set that is all here and current is Ready even while
/// the fetch every sync starts is checking it again.
fn models_state(missing: Vec<String>, current: bool, fetch: Fetch, account: bool) -> ModelsStateVm {
    let (state, sentence) = match fetch {
        _ if missing.is_empty() && current => (
            ModelsState::Ready,
            "The transcription models are on this Mac.".to_owned(),
        ),
        Fetch::Fetching => (
            ModelsState::Fetching,
            "Fetching the transcription models from your account\u{2026}".to_owned(),
        ),
        Fetch::Failed(sentence) => (ModelsState::Failed, sentence),
        Fetch::NoAccount => (ModelsState::NoAccount, NO_ACCOUNT.to_owned()),
        Fetch::Idle if !account => (ModelsState::NoAccount, NO_ACCOUNT.to_owned()),
        Fetch::Idle if missing.is_empty() => (ModelsState::Missing, MODELS_UPDATING.to_owned()),
        Fetch::Idle => (
            ModelsState::Missing,
            EngineUnavailable::ModelsMissing {
                missing: missing.clone(),
            }
            .sentence(),
        ),
    };
    ModelsStateVm {
        state,
        sentence,
        missing,
        version: None,
    }
}

/// Bring the models up to date from the config repository, in the
/// background and one fetch at a time: the groups of the roles this machine
/// can run (`model_files::fetch_groups`). A machine that runs neither
/// transcription nor turn models fetches nothing; the phone fetches only the
/// turn models (11 MB), never the hundreds of megabytes it would not load.
/// The turn models are then loaded, whatever the fetch did: models already
/// in place are used while the account is unreachable.
pub fn spawn_models_fetch(platform: Arc<dyn Platform>) {
    let transcribes = transcription_supported();
    let takes_turns = crate::voice_turn_models::supported();
    if !transcribes && !takes_turns {
        return;
    }
    let data_dir = match platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "models: no data directory for the models");
            return;
        }
    };
    let Some(fetching) = begin_fetch() else {
        return;
    };
    if takes_turns {
        *lock(&TURN_FETCH) = TurnFetch::Fetching;
    }
    tauri::async_runtime::spawn(async move {
        let _fetching = fetching;
        if takes_turns {
            announce_turn_models().await;
        }
        let dest = models_root(&data_dir);
        let active = crate::org_models::active();
        let paths = crate::org_models::set_paths(active.as_ref());
        let repo = crate::org_models::repo_set(active.as_ref());
        let (vad, smart_turn) = registry::get_turn_models(&data_dir).unwrap_or_else(|error| {
            tracing::warn!(%error, "models: the turn model picks could not be read");
            Default::default()
        });
        // `FETCH` is also the one-run-at-a-time mark (two runs into `dest`
        // would share its object store), so transcription's outcome is
        // written only once every group is done.
        let mut transcription = None;
        let groups =
            model_files::fetch_groups(transcribes, takes_turns, &paths, &repo, &vad, &smart_turn);
        for group in groups {
            let outcome = crate::org_models::hydrate_models(dest.clone(), &group).await;
            let next = match outcome {
                Ok(report) => {
                    tracing::info!(
                        group = group.name,
                        fetched = report.downloaded,
                        copied = report.copied,
                        kept = report.skipped,
                        bytes = report.downloaded_bytes + report.copied_bytes,
                        "models: up to date"
                    );
                    Fetch::Idle
                }
                Err(crate::org_models::ModelsFetchError::NoServer) => Fetch::NoAccount,
                Err(crate::org_models::ModelsFetchError::Failed(sentence)) => {
                    tracing::warn!(group = group.name, %sentence, "models: could not be fetched");
                    Fetch::Failed(sentence)
                }
            };
            if group.name == model_files::TURN_GROUP {
                // Loaded before the fetch reads as over, so the line never
                // says "missing" between the files landing and the load.
                let loaded = tokio::task::spawn_blocking({
                    let data_dir = data_dir.clone();
                    move || crate::voice_turn_models::refresh(&data_dir)
                })
                .await;
                if let Err(error) = loaded {
                    tracing::warn!(%error, "voice: the turn models load ended unexpectedly");
                }
                *lock(&TURN_FETCH) = next.into_turn();
                announce_turn_models().await;
            } else {
                transcription = Some(next);
            }
        }
        if let Some(next) = transcription {
            *lock(&FETCH) = next;
        }
    });
}

/// Tell every window the turn models' line moved (`voice_ipc::announce_wake`),
/// off the async workers: reading the line hashes files. Awaited, so the
/// fetch's start is announced before its end.
async fn announce_turn_models() {
    if let Err(error) = tokio::task::spawn_blocking(crate::voice_ipc::announce_wake).await {
        tracing::warn!(%error, "voice: the turn models' line announce ended unexpectedly");
    }
}

/// What the last fetch of the turn group left behind, for the voice
/// settings' line (`keeper_recordings::voice::turn_models::turn_models_state`).
pub fn turn_fetch() -> TurnFetch {
    lock(&TURN_FETCH).clone()
}

static TURN_FETCH: Mutex<TurnFetch> = Mutex::new(TurnFetch::Idle);

impl Fetch {
    fn into_turn(self) -> TurnFetch {
        match self {
            Self::Idle => TurnFetch::Idle,
            Self::Fetching => TurnFetch::Fetching,
            Self::Failed(sentence) => TurnFetch::Failed(sentence),
            Self::NoAccount => TurnFetch::NoAccount,
        }
    }
}

/// Marks a fetch under way; `None` when one already is.
fn begin_fetch() -> Option<FetchingGuard> {
    let mut fetch = lock(&FETCH);
    if *fetch == Fetch::Fetching {
        return None;
    }
    *fetch = Fetch::Fetching;
    Some(FetchingGuard)
}

/// Held by the fetch task: a task that panics, or is dropped with the
/// runtime, still lets the next fetch start instead of leaving `Fetching`
/// behind for good. A group the run never reached reads as `Idle`.
struct FetchingGuard;

impl Drop for FetchingGuard {
    fn drop(&mut self) {
        let mut fetch = lock(&FETCH);
        if *fetch == Fetch::Fetching {
            *fetch = Fetch::Idle;
        }
        let mut turn = lock(&TURN_FETCH);
        if *turn == TurnFetch::Fetching {
            *turn = TurnFetch::Idle;
        }
    }
}

fn status_vm(platform: &Arc<dyn Platform>) -> Result<TranscriptionStatusVm, IpcError> {
    let dir = data_dir(platform.as_ref())?;
    let reason = availability()
        .as_ref()
        .err()
        .map(EngineUnavailable::sentence);
    let (asr_model, diarization_model) =
        registry::get_transcription_models(&dir).map_err(to_ipc_error)?;
    Ok(TranscriptionStatusVm {
        available: reason.is_none(),
        reason,
        models: models_vm(&dir),
        language: registry::get_transcription_language(&dir).map_err(to_ipc_error)?,
        after_recording: registry::get_transcription_after_recording(&dir).map_err(to_ipc_error)?,
        asr_model,
        diarization_model,
        voices_drives: voices_drives(platform)
            .into_iter()
            .map(|drive| VoicesDriveVm {
                profile_id: drive.profile_id,
                name: drive.name,
                local_path: drive.local_path.to_string_lossy().into_owned(),
                voices_root: drive.root.to_string_lossy().into_owned(),
                subfolder: drive.subfolder,
            })
            .collect(),
    })
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

struct Job {
    id: String,
    target: PathBuf,
    /// `None` for an automatic job: its progress is logged only.
    channel: Option<Channel<TranscriptionProgressVm>>,
    /// The person asked to replace the transcript, corrections and all: the
    /// job writes over it instead of refusing (see [`write_fresh_transcript`]).
    replace: bool,
    /// Nobody asked for it: the recording that arrived (D-73).
    arriving: Option<Arriving>,
    cancel: Arc<AtomicBool>,
    platform: Arc<dyn Platform>,
    progress: Mutex<Progress>,
}

/// Between a running job's own batches, a batch this often, so a surface
/// sees the bar move and the time pass during a long step.
const HEARTBEAT: Duration = Duration::from_secs(1);

/// Where a job is, for its batches and the heartbeats between them.
struct Progress {
    /// When the job started running (not when it was queued).
    started: Instant,
    phase: TranscriptionPhase,
    part: u32,
    parts: u32,
    /// 0-based track of the part being heard.
    track: usize,
    phase_started: Instant,
    /// Known once every part's audio has been probed.
    estimate: Option<Estimate>,
}

impl Progress {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            phase: TranscriptionPhase::Queued,
            part: 0,
            parts: 0,
            track: 0,
            phase_started: now,
            estimate: None,
        }
    }

    /// How much of the job is done, never less than before.
    fn fraction(&mut self) -> Option<f32> {
        let elapsed = self.phase_started.elapsed().as_secs_f64();
        let part = usize::try_from(self.part.saturating_sub(1)).unwrap_or(usize::MAX);
        match &mut self.estimate {
            Some(estimate) => Some(estimate.at(self.phase, part, self.track, elapsed)),
            None => (self.phase == TranscriptionPhase::Done).then_some(1.0),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// A job queued or running, as a cancel and a removal see it.
struct Queued {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    requested: bool,
    cancel: Arc<AtomicBool>,
    target: PathBuf,
    /// Nobody asked for it.
    by_itself: bool,
}

impl Queued {
    /// Whether it transcribes `folder` or a file inside it. `folder` is canonical; the
    /// target is compared as given and resolved.
    fn touches(&self, folder: &Path) -> bool {
        self.target.starts_with(folder)
            || self
                .target
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(folder))
    }
}

struct Jobs {
    next_id: AtomicU64,
    /// Every job queued or running, by id — what a cancel finds — with what
    /// it transcribes, so a recording being read is not removed under it.
    cancels: Mutex<HashMap<String, Queued>>,
    queue: mpsc::Sender<Job>,
}

static JOBS: LazyLock<Jobs> = LazyLock::new(|| {
    let (queue, inbox) = mpsc::channel::<Job>();
    let spawned = std::thread::Builder::new()
        .name("keeper-transcription-jobs".into())
        .spawn(move || {
            for job in inbox {
                // A panicking job still ends in its one terminal batch, and
                // the worker lives on for the jobs queued behind it.
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_job(&job)));
                if ran.is_err() {
                    let sentence = "Transcription stopped unexpectedly.".to_owned();
                    job.arrival_ended(Ended::Failed(sentence.clone()));
                    job.report(TranscriptionPhase::Failed, 0, 0, Some(sentence), None);
                }
                lock(&JOBS.cancels).remove(&job.id);
            }
        });
    if let Err(error) = spawned {
        // The sender then has no receiver: every enqueue fails with a sentence.
        tracing::error!(%error, "transcription: the job worker could not start");
    }
    Jobs {
        next_id: AtomicU64::new(1),
        cancels: Mutex::new(HashMap::new()),
        queue,
    }
});

/// Queue a job; answers its id. Refused only when the worker is gone. A job nobody asked
/// for gives way to it.
fn enqueue(
    platform: Arc<dyn Platform>,
    target: PathBuf,
    channel: Option<Channel<TranscriptionProgressVm>>,
    replace: bool,
) -> Result<String, String> {
    stop_arrivals();
    enqueue_job(platform, target, channel, replace, None)
}

/// Has every job nobody asked for end at its next step.
pub(crate) fn stop_arrivals() {
    for queued in lock(&JOBS.cancels).values() {
        if queued.by_itself {
            queued.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// How long a removal waits for a job nobody asked for to end its step.
const STOPPING: Duration = Duration::from_secs(5);

/// Has a job nobody asked for let go of `folder`, which is canonical; whether it still
/// holds it.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn arrival_holds(folder: &Path) -> bool {
    let holds = || {
        lock(&JOBS.cancels)
            .values()
            .any(|queued| queued.by_itself && queued.touches(folder))
    };
    if !holds() {
        return false;
    }
    stop_arrivals();
    let until = Instant::now() + STOPPING;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        if !holds() {
            return false;
        }
    }
    true
}

/// Queue the recording that arrived in `folder` (D-73).
pub(crate) fn enqueue_arrival(
    platform: Arc<dyn Platform>,
    folder: PathBuf,
    arriving: &Arriving,
) -> Result<String, String> {
    enqueue_job(platform, folder, None, false, Some(arriving.clone()))
}

fn enqueue_job(
    platform: Arc<dyn Platform>,
    target: PathBuf,
    channel: Option<Channel<TranscriptionProgressVm>>,
    replace: bool,
    arriving: Option<Arriving>,
) -> Result<String, String> {
    let jobs = &*JOBS;
    let id = format!(
        "transcribe-{}",
        jobs.next_id.fetch_add(1, Ordering::Relaxed)
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        id: id.clone(),
        target,
        channel,
        replace,
        arriving,
        cancel,
        platform,
        progress: Mutex::new(Progress::new()),
    };
    lock(&jobs.cancels).insert(id.clone(), job.queued());
    job.report(TranscriptionPhase::Queued, 0, 0, None, None);
    if jobs.queue.send(job).is_err() {
        lock(&jobs.cancels).remove(&id);
        return Err("The transcription worker is not running; restart keeper.".to_owned());
    }
    Ok(id)
}

/// Whether a queued or running job transcribes `folder` or a file inside it.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn job_touches(folder: &Path) -> bool {
    lock(&JOBS.cancels)
        .values()
        .any(|queued| queued.touches(folder))
}

/// How a job stopped short.
enum Stop {
    Cancelled,
    Failed(String),
    /// The transcript already there is one keeper will not overwrite on its
    /// own — corrected, or unreadable. A `replace` job gets past it.
    Kept(String),
    /// What the job was to transcribe is gone — a recording removed before
    /// its queued job ran. Nothing failed; the job ends quietly.
    Gone,
    /// A job nobody asked for gave way: to a recording that began, to the battery, or
    /// to other audio its source wrote meanwhile. The recording is due as before.
    GaveWay,
}

impl From<String> for Stop {
    fn from(sentence: String) -> Self {
        Self::Failed(sentence)
    }
}

impl From<EngineError> for Stop {
    fn from(error: EngineError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl Job {
    fn queued(&self) -> Queued {
        Queued {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            requested: self.channel.is_some(),
            cancel: Arc::clone(&self.cancel),
            target: self.target.clone(),
            by_itself: self.arriving.is_some(),
        }
    }

    /// A running step: `track` (0-based) of `part` (1-based) of `parts`.
    /// Every step starts its own clock, even in the phase before it.
    fn step(&self, phase: TranscriptionPhase, part: u32, parts: u32, track: usize) {
        {
            let mut progress = lock(&self.progress);
            progress.track = track;
            progress.phase = phase;
            progress.phase_started = Instant::now();
        }
        self.report(phase, part, parts, None, None);
    }

    /// One batch. A non-terminal phase is where the job now is; a terminal
    /// one keeps the part it stopped in for the estimate.
    fn report(
        &self,
        phase: TranscriptionPhase,
        part: u32,
        parts: u32,
        message: Option<String>,
        transcript_path: Option<String>,
    ) {
        let batch = self.batch(phase, part, parts, message, transcript_path);
        self.send(batch);
    }

    /// The batch [`Job::report`] sends, logged and counted in the progress.
    fn batch(
        &self,
        phase: TranscriptionPhase,
        part: u32,
        parts: u32,
        message: Option<String>,
        transcript_path: Option<String>,
    ) -> TranscriptionProgressVm {
        tracing::info!(
            job = %self.id,
            target = %self.target.display(),
            ?phase,
            part,
            parts,
            message = message.as_deref().unwrap_or(""),
            "transcription: progress"
        );
        let (fraction, elapsed_ms) = {
            let mut progress = lock(&self.progress);
            if progress.phase != phase {
                progress.phase_started = Instant::now();
            }
            progress.phase = phase;
            if !is_terminal(phase) {
                progress.part = part;
                progress.parts = parts;
            }
            (progress.fraction(), progress.elapsed_ms())
        };
        TranscriptionProgressVm {
            job_id: self.id.clone(),
            phase,
            part,
            parts,
            message,
            transcript_path,
            fraction,
            elapsed_ms,
            replaceable: false,
        }
    }

    /// The batch between two steps: where the job is, and how far that is by
    /// now. Not logged — the steps are.
    fn heartbeat(&self) {
        let batch = {
            let mut progress = lock(&self.progress);
            TranscriptionProgressVm {
                job_id: self.id.clone(),
                phase: progress.phase,
                part: progress.part,
                parts: progress.parts,
                message: None,
                transcript_path: None,
                fraction: progress.fraction(),
                elapsed_ms: progress.elapsed_ms(),
                replaceable: false,
            }
        };
        self.send(batch);
    }

    fn send(&self, batch: TranscriptionProgressVm) {
        if let Some(channel) = &self.channel {
            // A closed channel is a surface that went away; the job goes on.
            let _ = channel.send(batch);
        }
    }

    /// Every part's length is known: from here on the fraction is estimated.
    fn estimate(&self, parts: &[PartLoad]) {
        lock(&self.progress).estimate = Some(Estimate::new(parts));
    }

    fn check(&self) -> Result<(), Stop> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        if let Some(arriving) = &self.arriving {
            // Revalidate principal/consent authorization on every worker
            // checkpoint (audio hearing and voice-bank re-embedding) so an
            // account switch, opt-out, or lock aborts queued work immediately
            // without processing audio or writing embeddings (Round 9, P1 #6).
            let data_dir = self
                .platform
                .data_dir()
                .map_err(|error| Stop::Failed(error.to_string()))?;
            if !arrivals::is_authorized_for_job(self.platform.as_ref(), &data_dir, arriving) {
                return Err(Stop::GaveWay);
            }
            if !arrivals::may_go_on() {
                return Err(Stop::GaveWay);
            }
        }
        Ok(())
    }

    /// Writes down how it went, where nobody asked for this job.
    fn arrival_ended(&self, ended: Ended) {
        let Some(arriving) = &self.arriving else {
            return;
        };
        match self.platform.data_dir() {
            Ok(dir) => arrivals::ended(&dir, arriving, ended),
            Err(error) => {
                tracing::warn!(%error, "transcription: no data directory to write down how it went");
            }
        }
    }
}

impl Watch for Job {
    type Stop = Stop;

    fn check(&self) -> Result<(), Stop> {
        Job::check(self)
    }

    fn step(&self, phase: TranscriptionPhase, part: u32, parts: u32, track: usize) {
        Job::step(self, phase, part, parts, track);
    }

    fn loads(&self, parts: &[PartLoad]) {
        self.estimate(parts);
    }
}

fn is_terminal(phase: TranscriptionPhase) -> bool {
    matches!(
        phase,
        TranscriptionPhase::Done | TranscriptionPhase::Failed | TranscriptionPhase::Cancelled
    )
}

/// Run one job to its one terminal batch. While it runs, a surface that
/// watches it gets a heartbeat every [`HEARTBEAT`]; the heartbeats stop
/// before the terminal batch is sent, so that batch is the last.
fn run_job(job: &Job) {
    {
        let mut progress = lock(&job.progress);
        progress.started = Instant::now();
        progress.phase_started = progress.started;
    }
    let outcome = std::thread::scope(|scope| {
        let (stop, beats) = mpsc::channel::<()>();
        if job.channel.is_some() {
            scope.spawn(move || {
                while beats.recv_timeout(HEARTBEAT) == Err(mpsc::RecvTimeoutError::Timeout) {
                    job.heartbeat();
                }
            });
        }
        let outcome = transcribe(job);
        drop(stop);
        outcome
    });
    job.arrival_ended(match &outcome {
        Ok(_) => Ended::Done,
        Err(Stop::Failed(sentence)) => Ended::Failed(sentence.clone()),
        Err(_) => Ended::GaveWay,
    });
    match outcome {
        Ok(path) => job.report(
            TranscriptionPhase::Done,
            0,
            0,
            None,
            Some(path.to_string_lossy().into_owned()),
        ),
        Err(Stop::Cancelled | Stop::GaveWay) => {
            job.report(TranscriptionPhase::Cancelled, 0, 0, None, None);
        }
        Err(Stop::Gone) => {
            tracing::info!(job = %job.id, "transcription: what the job was to transcribe is gone");
            job.report(TranscriptionPhase::Cancelled, 0, 0, None, None);
        }
        Err(Stop::Failed(sentence)) => {
            tracing::warn!(job = %job.id, %sentence, "transcription: the job failed");
            job.report(TranscriptionPhase::Failed, 0, 0, Some(sentence), None);
        }
        Err(Stop::Kept(sentence)) => {
            tracing::info!(job = %job.id, %sentence, "transcription: the transcript was kept");
            let mut batch = job.batch(TranscriptionPhase::Failed, 0, 0, Some(sentence), None);
            batch.replaceable = true;
            job.send(batch);
        }
    }
}

/// Every read-modify-write of a transcript — each correction, each assign —
/// and a job's final write run under this, so none of them writes over a
/// change another made between its read and its write.
static TRANSCRIPT_WRITES: Mutex<()> = Mutex::new(());

/// Q2: a transcript somebody corrected is theirs; an untouched one is ours
/// to replace.
fn refuse_overwrite(out_json: &Path) -> Result<(), Stop> {
    if !out_json.is_file() {
        return Ok(());
    }
    let existing = read_transcript(out_json).map_err(|error| {
        Stop::Kept(format!(
            "{error} keeper will not overwrite a transcript it cannot read on its own. \
             Transcribe again to replace it."
        ))
    })?;
    if existing.is_corrected() {
        return Err(Stop::Kept(
            "This transcript has corrections in it, so keeper will not overwrite it on its own. \
             Transcribe again to replace it."
                .to_owned(),
        ));
    }
    Ok(())
}

/// Q5: every bank clip without an embedding for the current model gets one,
/// so a model change recognizes people from their kept clips. Checks `job`
/// before reading each clip and before writing any embedding so unauthorized
/// or cancelled arrival jobs never mutate the voice bank (Round 9, P1 #6).
fn re_embed_bank(
    engine: &dyn SpeechEngine,
    root: &Path,
    bank: &Bank,
    model: &str,
    job: &Job,
) -> Result<bool, Stop> {
    let mut wrote = false;
    for (person, clip, rel) in bank.missing_embeddings(model) {
        job.check()?;
        let embedded = bank_path(root, &rel)
            .and_then(|path| std::fs::read(&path).map_err(|error| error.to_string()))
            .and_then(|bytes| wav_samples(&bytes).map_err(|error| error.to_string()))
            .and_then(|samples| engine.embed(&samples).map_err(|error| error.to_string()));
        let plan = match embedded {
            Ok(Some(vector)) => bank.plan_embedding(&person, &clip, vector, model),
            Ok(None) => {
                tracing::info!(%rel, "transcription: a bank clip is too short to embed");
                continue;
            }
            Err(error) => {
                tracing::warn!(%rel, %error, "transcription: a bank clip could not be embedded");
                continue;
            }
        };
        job.check()?;
        let write_result = {
            let _writing = lock(&TRANSCRIPT_WRITES);
            let fresh_bank = Bank::load(root);
            if fresh_bank.person(&person).is_none() {
                continue;
            }
            plan.map_err(|error| error.to_string())
                .and_then(|plan| execute_plan(root, &only_absent(root, plan)))
        };
        match write_result {
            Ok(()) => wrote = true,
            Err(error) => {
                tracing::warn!(%rel, %error, "transcription: a bank embedding was not stored");
            }
        }
    }
    Ok(wrote)
}

/// A re-embed plan without the files already there: the core plans an
/// embedding deterministically, so one another device wrote first is the
/// same file, and rewriting it would only churn the sync.
fn only_absent(root: &Path, mut plan: BankPlan) -> BankPlan {
    plan.writes
        .retain(|write| !bank_path(root, &write.rel_path).is_ok_and(|path| path.exists()));
    plan
}

/// The job itself: plan, load, hear every part, match, assemble, write.
fn transcribe(job: &Job) -> Result<PathBuf, Stop> {
    // A job on a keeper-files drive's file that is not here fetches it
    // first (D-2's explicit verb; 119.4): the recording's segments, or the
    // file itself. One that arrived was fetched before it was queued, and a server
    // that is away by now is no fault of its audio.
    if job.arriving.is_none() {
        crate::files_drives::fetch_target(&job.target).map_err(Stop::Failed)?;
    }
    if !job.target.exists() {
        return Err(Stop::Gone);
    }
    // A person's job, or another device's, was done first.
    if job.arriving.is_some() && has_transcript(&job.target) {
        return Err(Stop::GaveWay);
    }
    let data_dir = job
        .platform
        .data_dir()
        .map_err(|error| Stop::Failed(error.to_string()))?;
    // Revalidate queued arrival authorization BEFORE loading audio, models, or
    // voice banks so revoked/switched principals never process recordings or
    // write voice embeddings (Round 9, P1 #6).
    if job.arriving.as_ref().is_some_and(|arriving| {
        !arrivals::is_still_ours(job.platform.as_ref(), &data_dir, arriving)
    }) {
        return Err(Stop::GaveWay);
    }
    let engine = platform_engine();
    if let Err(reason) = availability() {
        return Err(Stop::Failed(reason.sentence()));
    }

    let plan = if job.target.is_dir() && is_session_folder(&job.target) {
        let manifest =
            SessionManifest::load(&job.target).map_err(|error| Stop::Failed(error.to_string()))?;
        plan_for_session(&job.target, &manifest)
    } else {
        plan_for_file(&job.target)
    }
    .map_err(|refusal| Stop::Failed(refusal.to_string()))?;
    if !job.replace {
        refuse_overwrite(&plan.out_json)?;
    }
    job.check()?;

    let parts = u32::try_from(plan.parts.len()).unwrap_or(u32::MAX);
    let from_elsewhere = plan.recorded_at.as_ref().map(|_| Heard::of(&job.target));
    let drive = voices_for(&job.platform, &job.target);
    let set = load_models(engine.as_ref(), &data_dir)?;
    let language = registry::get_transcription_language(&data_dir).unwrap_or_default();

    let heard = hear(engine.as_ref(), &plan, language, job)?;
    job.report(TranscriptionPhase::Matching, parts, parts, None, None);
    let bank = match drive.as_ref() {
        Some(drive) => {
            let bank = Bank::load(&drive.root);
            for warning in &bank.warnings {
                tracing::warn!(%warning, drive = %drive.name, "transcription: a bank file was skipped");
            }
            if re_embed_bank(
                engine.as_ref(),
                &drive.root,
                &bank,
                &set.embedding_model,
                job,
            )? {
                Some(Bank::load(&drive.root))
            } else {
                Some(bank)
            }
        }
        None => None,
    };
    let transcript = write_up(
        &plan,
        heard,
        bank.as_ref(),
        &set,
        language,
        engine.as_ref(),
        now_stamp,
    );

    // Its source may have written another audio while this one was heard.
    if from_elsewhere
        .as_ref()
        .is_some_and(|before| *before != Heard::of(&job.target))
    {
        return Err(match job.arriving {
            Some(_) => Stop::GaveWay,
            None => Stop::Failed(REPLACED.to_owned()),
        });
    }
    // Another Mac may have been chosen for the drive meanwhile, and transcribes it too.
    if job.arriving.as_ref().is_some_and(|arriving| {
        !arrivals::is_still_ours(job.platform.as_ref(), &data_dir, arriving)
    }) {
        return Err(Stop::GaveWay);
    }
    let transcript = finish_with_bank(
        job,
        &plan.out_json,
        &plan.out_md,
        &transcript,
        parts,
        drive.as_ref().map(|d| d.root.as_path()),
    )?;
    if let Some(Heard { id: Some(id), .. }) = &from_elsewhere {
        let json = transcript.to_json().map_err(|error| error.to_string())?;
        let files = [
            (SESSION_TRANSCRIPT_JSON.to_owned(), json.into_bytes()),
            (
                SESSION_TRANSCRIPT_MD.to_owned(),
                render::markdown(&transcript).into_bytes(),
            ),
        ];
        arrivals::wrote(&data_dir, &job.target, id, &files);
    }
    Ok(plan.out_json)
}

const REPLACED: &str = "This recording was replaced while it was transcribed. Try again.";

/// Which audio of a recording from elsewhere was heard.
#[derive(Debug, PartialEq, Eq)]
struct Heard {
    id: Option<String>,
    revision: Option<u32>,
    audio: Option<(String, u64)>,
}

impl Heard {
    fn of(folder: &Path) -> Self {
        let session = SessionManifest::load(folder).ok();
        let recording = session
            .as_ref()
            .and_then(|session| session.outside())
            .map(|outside| &outside.recording);
        Self {
            id: recording.map(|one| one.id()),
            revision: recording.map(|one| one.revision),
            audio: recording.and_then(|one| {
                let bytes = std::fs::symlink_metadata(folder.join(&one.audio))
                    .ok()?
                    .len();
                Some((one.audio.clone(), bytes))
            }),
        }
    }
}

/// The job's last step. A job cancelled by now writes nothing, so a
/// cancelled "Transcribe again" keeps the transcript it would have replaced.
#[cfg_attr(not(test), allow(dead_code))]
fn finish(
    job: &Job,
    json: &Path,
    md: &Path,
    transcript: &Transcript,
    parts: u32,
) -> Result<(), Stop> {
    finish_with_bank(job, json, md, transcript, parts, None).map(|_| ())
}

fn finish_with_bank(
    job: &Job,
    json: &Path,
    md: &Path,
    transcript: &Transcript,
    parts: u32,
    bank_root: Option<&Path>,
) -> Result<Transcript, Stop> {
    job.check()?;
    job.report(TranscriptionPhase::Writing, parts, parts, None, None);
    write_fresh_transcript_for_bank(json, md, transcript, job.replace, bank_root)
}

/// A job's write, under [`TRANSCRIPT_WRITES`]. A plain job writes only if
/// nobody corrected the transcript while the job was hearing it — the check
/// at the job's start is minutes old by now. A `replace` job deletes the old
/// transcript and its markdown here, at the write and not at the start, so a
/// job that fails or is cancelled on the way leaves the old one in place.
#[cfg_attr(not(test), allow(dead_code))]
fn write_fresh_transcript(
    json: &Path,
    md: &Path,
    transcript: &Transcript,
    replace: bool,
) -> Result<(), Stop> {
    write_fresh_transcript_for_bank(json, md, transcript, replace, None).map(|_| ())
}

fn write_fresh_transcript_for_bank(
    json: &Path,
    md: &Path,
    transcript: &Transcript,
    replace: bool,
    bank_root: Option<&Path>,
) -> Result<Transcript, Stop> {
    let _writing = lock(&TRANSCRIPT_WRITES);
    if replace {
        for old in [json, md] {
            match std::fs::remove_file(old) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(Stop::Failed(format!(
                        "{} could not be removed: {error}",
                        old.display()
                    )));
                }
            }
        }
    } else {
        refuse_overwrite(json)?;
    }
    // Re-check bank tombstones under `TRANSCRIPT_WRITES` so a job that started
    // before `voices_person_delete` never re-injects a just-forgotten person's
    // identity or voice vector (`INV-5`).
    let mut final_transcript = transcript.clone();
    if let Some(root) = bank_root {
        let fresh_bank = Bank::load(root);
        let mut forgotten: std::collections::HashSet<String> = std::collections::HashSet::new();
        for tombstone in &fresh_bank.tombstones {
            if tombstone.merged_into.is_none() {
                forgotten.extend(fresh_bank.ids_for_forget(&tombstone.id));
            }
        }
        if !forgotten.is_empty() {
            let id_refs: std::collections::HashSet<&str> =
                forgotten.iter().map(String::as_str).collect();
            if let Some((scrubbed, _)) =
                keeper_recordings::transcription::forget_person_in_transcript(
                    final_transcript.clone(),
                    &id_refs,
                )
            {
                final_transcript = scrubbed;
            }
        }
    }
    write_transcript(json, md, &final_transcript).map_err(Stop::Failed)?;
    Ok(final_transcript)
}

/// The after-recording hook (AD-348), from `RecordingSink::finalize`: when
/// the setting is on, this Mac can transcribe, the models are here and the
/// session's drive keeps voices, the session is queued. Never blocks the
/// caller and never fails it — every "no" is a log line, and a session that
/// was not transcribed is not retried (the Files action does it).
pub fn after_recording(platform: Arc<dyn Platform>, folder: PathBuf, profile_id: Option<String>) {
    if !transcription_supported() {
        return;
    }
    let Some(profile_id) = profile_id else {
        tracing::info!("transcription: this session is not on a drive, so it is not transcribed");
        return;
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(dir) = platform.data_dir() else {
            return;
        };
        match registry::get_transcription_after_recording(&dir) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::warn!(%error, "transcription: the after-recording setting could not be read");
                return;
            }
        }
        let keeps_voices = voices_drives(&platform)
            .iter()
            .any(|drive| drive.profile_id == profile_id);
        if !keeps_voices {
            tracing::info!(
                profile = %profile_id,
                "transcription: this session's drive keeps no voices, so it is not transcribed"
            );
            return;
        }
        // A model picked in Settings that is not here says so in its own
        // words; the automatic job has no surface but the log.
        if let Err(sentence) = model_set(&dir) {
            tracing::warn!(%sentence, "transcription: the session is not transcribed");
            return;
        }
        if !models_ready(&dir) {
            tracing::info!(
                "transcription: the models are not on this Mac, so the session is not transcribed"
            );
            return;
        }
        match enqueue(Arc::clone(&platform), folder, None, false) {
            Ok(id) => tracing::info!(job = %id, "transcription: the finished session is queued"),
            Err(sentence) => tracing::warn!(%sentence, "transcription: the session was not queued"),
        }
    });
}

// ---------------------------------------------------------------------------
// Commands: status, models, settings, jobs
// ---------------------------------------------------------------------------

/// Run a command's body on the blocking pool (AD-34-5): every one of them
/// reads the registry, sync.db or a voices bank — which may sit on an
/// external volume — and none may freeze the window while it does.
pub(crate) async fn off_main<T: Send + 'static>(
    body: impl FnOnce() -> Result<T, IpcError> + Send + 'static,
) -> Result<T, IpcError> {
    crate::ipc::off_async_runtime(body).await?
}

/// Settings → Transcription.
#[tauri::command]
pub async fn transcription_status(
    state: State<'_, AppState>,
) -> Result<TranscriptionStatusVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || status_vm(&platform)).await
}

/// Fetch (or bring up to date) the models from the account's config
/// repository; answers the status with the fetch under way.
#[tauri::command]
pub async fn transcription_models_fetch(
    state: State<'_, AppState>,
) -> Result<TranscriptionStatusVm, IpcError> {
    if let Err(reason) = availability() {
        return Err(unsupported(reason));
    }
    if !crate::org_models::has_server() {
        *lock(&FETCH) = Fetch::NoAccount;
    } else {
        spawn_models_fetch(Arc::clone(&state.platform));
    }
    let platform = Arc::clone(&state.platform);
    off_main(move || status_vm(&platform)).await
}

/// The models Settings may pick per role, and what the config repository
/// names — the choice a blank setting keeps.
#[tauri::command]
pub async fn transcription_models_available(
    state: State<'_, AppState>,
) -> Result<TranscriptionModelsVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let root = models_root(&data_dir(platform.as_ref())?);
        let defaults = repo_model_set(&root).unwrap_or_default();
        let (asr, diarization) = model_files::available(&root);
        let choices = |dirs: Vec<model_files::ModelDir>| {
            dirs.into_iter()
                .map(|dir| ModelChoiceVm {
                    id: dir.id,
                    complete: dir.complete,
                })
                .collect()
        };
        Ok(TranscriptionModelsVm {
            asr: choices(asr),
            diarization: choices(diarization),
            defaults: ModelDefaultsVm {
                asr: defaults.asr_dir,
                diarization: defaults.diarizer_dir,
            },
        })
    })
    .await
}

/// Write the transcription settings through the registry, where the
/// account's settings sync observes them. `None` leaves a setting alone; a
/// model id of `""` returns that role to the config repository's choice.
#[tauri::command]
pub async fn transcription_settings_set(
    state: State<'_, AppState>,
    language: Option<TranscriptionLanguage>,
    after_recording: Option<bool>,
    asr_model: Option<String>,
    diarization_model: Option<String>,
) -> Result<TranscriptionStatusVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let dir = data_dir(platform.as_ref())?;
        if let Some(language) = language {
            registry::set_transcription_language(&dir, language).map_err(to_ipc_error)?;
        }
        if let Some(enabled) = after_recording {
            registry::set_transcription_after_recording(&dir, enabled).map_err(to_ipc_error)?;
        }
        if let Some(id) = asr_model {
            registry::set_transcription_asr_model(&dir, &id).map_err(to_ipc_error)?;
        }
        if let Some(id) = diarization_model {
            registry::set_transcription_diarization_model(&dir, &id).map_err(to_ipc_error)?;
        }
        status_vm(&platform)
    })
    .await
}

/// Transcribe a media file or a recording session folder (absolute path).
/// Answers the job id at once; everything after streams over `channel`,
/// ending in exactly one terminal batch. `replace` (default false) is
/// "Transcribe again": the existing transcript is replaced even when it
/// holds corrections — the surface asked the person first.
#[tauri::command]
pub fn transcription_start(
    state: State<'_, AppState>,
    path: String,
    channel: Channel<TranscriptionProgressVm>,
    replace: Option<bool>,
) -> Result<String, IpcError> {
    if let Err(reason) = availability() {
        return Err(unsupported(reason));
    }
    enqueue(
        Arc::clone(&state.platform),
        PathBuf::from(path),
        Some(channel),
        replace.unwrap_or(false),
    )
    .map_err(refused)
}

/// Cancel a queued or running job. Unknown or finished ids are not an error:
/// the surface can race a cancel against the job's own end.
#[tauri::command]
pub fn transcription_cancel(job_id: String) -> Result<(), IpcError> {
    if let Some(queued) = lock(&JOBS.cancels).get(&job_id) {
        queued.cancel.store(true, Ordering::SeqCst);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Commands: the transcript viewer
// ---------------------------------------------------------------------------

/// The viewer's model for the transcript at `path`, with the people of the
/// voices drive it belongs to.
fn transcript_vm(
    platform: &Arc<dyn Platform>,
    path: &Path,
    transcript: Transcript,
) -> TranscriptVm {
    let people = voices_for(platform, path)
        .map(|drive| PersonVm::list(&Bank::load(&drive.root), &transcript.engine.embedding))
        .unwrap_or_default();
    TranscriptVm {
        path: path.to_string_lossy().into_owned(),
        source_path: transcript_source(path).map(|source| source.to_string_lossy().into_owned()),
        transcript,
        people,
    }
}

/// Read, correct, save — under [`TRANSCRIPT_WRITES`]: the one shape every
/// correction takes. `R` is whatever an edit answers beside the transcript.
fn correct<R>(
    platform: &Arc<dyn Platform>,
    path: &Path,
    edit: impl FnOnce(Transcript) -> Result<(Transcript, R), String>,
) -> Result<(TranscriptVm, R), IpcError> {
    let (corrected, answer) = {
        let _writing = lock(&TRANSCRIPT_WRITES);
        let transcript = read_transcript(path).map_err(refused)?;
        let (corrected, answer) = edit(transcript).map_err(refused)?;
        write_transcript(path, &markdown_path(path), &corrected).map_err(refused)?;
        (corrected, answer)
    };
    Ok((transcript_vm(platform, path, corrected), answer))
}

/// A correction that answers only the transcript.
fn correct_only(
    platform: &Arc<dyn Platform>,
    path: &Path,
    edit: impl FnOnce(Transcript) -> Result<Transcript, String>,
) -> Result<TranscriptVm, IpcError> {
    correct(platform, path, |t| edit(t).map(|t| (t, ()))).map(|(vm, ())| vm)
}

#[tauri::command]
pub async fn transcript_read(
    state: State<'_, AppState>,
    path: String,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let path = PathBuf::from(path);
        let transcript = read_transcript(&path).map_err(refused)?;
        Ok(transcript_vm(&platform, &path, transcript))
    })
    .await
}

/// Replace a line's text; answers the one-word substitutions the dictionary
/// could learn. Never touches the bank (AD-347).
#[tauri::command]
pub async fn transcript_edit_utterance(
    state: State<'_, AppState>,
    path: String,
    utterance_id: String,
    text: String,
) -> Result<CorrectionResultVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let (transcript, suggestions) = correct(&platform, Path::new(&path), |t| {
            edit_utterance(t, &utterance_id, &text).map_err(|error| error.to_string())
        })?;
        Ok(CorrectionResultVm {
            transcript,
            suggestions,
        })
    })
    .await
}

#[tauri::command]
pub async fn transcript_reassign_utterance(
    state: State<'_, AppState>,
    path: String,
    utterance_id: String,
    speaker_id: String,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            reassign_utterance(t, &utterance_id, &speaker_id).map_err(|error| error.to_string())
        })
    })
    .await
}

#[tauri::command]
pub async fn transcript_merge_speakers(
    state: State<'_, AppState>,
    path: String,
    from_id: String,
    into_id: String,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            merge_speakers(t, &from_id, &into_id).map_err(|error| error.to_string())
        })
    })
    .await
}

/// Name a speaker in this transcript only; an empty label clears it. No bank
/// write — naming a person is [`transcript_assign_speaker`].
#[tauri::command]
pub async fn transcript_rename_speaker(
    state: State<'_, AppState>,
    path: String,
    speaker_id: String,
    label: String,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            rename_speaker_label(t, &speaker_id, &label).map_err(|error| error.to_string())
        })
    })
    .await
}

/// Cut a line in two before its `word_index`th word; the words from there
/// on become a new line right after it.
#[tauri::command]
pub async fn transcript_split_utterance(
    state: State<'_, AppState>,
    path: String,
    utterance_id: String,
    word_index: usize,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            split_utterance(t, &utterance_id, word_index)
                .map(|(t, _)| t)
                .map_err(|error| error.to_string())
        })
    })
    .await
}

/// Add a line the recognizer missed, said by `speaker_id`, right after
/// `after_id`.
#[tauri::command]
pub async fn transcript_insert_utterance(
    state: State<'_, AppState>,
    path: String,
    after_id: String,
    speaker_id: String,
    text: String,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            insert_utterance_after(t, &after_id, &speaker_id, &text)
                .map(|(t, _)| t)
                .map_err(|error| error.to_string())
        })
    })
    .await
}

/// A speaker the diarizer did not tell apart, heard on `origin`; lines move
/// to it by [`transcript_reassign_utterance`].
#[tauri::command]
pub async fn transcript_add_speaker(
    state: State<'_, AppState>,
    path: String,
    origin: TrackOrigin,
    label: Option<String>,
) -> Result<TranscriptVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        correct_only(&platform, Path::new(&path), |t| {
            Ok(add_speaker(t, origin, label.as_deref()).0)
        })
    })
    .await
}

/// What the viewer's player plays for the transcript at `path`: its media,
/// part by part, located in the synced folders `keeper-file://` serves.
#[tauri::command]
pub async fn transcript_media(
    state: State<'_, AppState>,
    path: String,
) -> Result<TranscriptMediaVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let path = PathBuf::from(path);
        let transcript = read_transcript(&path).map_err(refused)?;
        let dir = path.parent().unwrap_or_else(|| Path::new(""));
        let manifest = (transcript.source.kind == SourceKind::Recording)
            .then(|| SessionManifest::load(dir).ok())
            .flatten();
        // A recording outside every synced folder still plays, by its
        // identity, when the index knows where it is (AD-353).
        let recording = manifest
            .as_ref()
            .and_then(|manifest| manifest.meta.as_ref()?.session_id.clone())
            .and_then(|id| crate::media_block_ipc::recording_place(&platform, &id));
        Ok(media_of(
            &transcript,
            dir,
            manifest.as_ref(),
            &synced_folders(&platform),
            recording.as_ref(),
        ))
    })
    .await
}

/// Every held synced folder, `(drive id, local path)`.
pub(crate) fn synced_folders(_platform: &Arc<dyn Platform>) -> Vec<(String, PathBuf)> {
    crate::files_drives::held()
        .into_iter()
        .map(|held| (held.id(), held.folder))
        .collect()
}

/// A person confirmed who a speaker is (AD-347): an existing person
/// (`person_id`) or a new one (`new_name`). The speaker's best clip and its
/// embedding go into the bank, then the transcript records the person.
#[tauri::command]
pub async fn transcript_assign_speaker(
    state: State<'_, AppState>,
    path: String,
    speaker_id: String,
    person_id: Option<String>,
    new_name: Option<String>,
) -> Result<TranscriptVm, IpcError> {
    let naming = match (new_name.as_deref().map(str::trim), person_id) {
        (Some(name), _) if !name.is_empty() => Naming::New(name.to_owned()),
        (_, Some(id)) => Naming::Existing(id),
        _ => return Err(refused("Choose a person, or give the speaker a name.")),
    };
    let platform = Arc::clone(&state.platform);
    off_main(move || assign(&platform, Path::new(&path), &speaker_id, naming)).await
}

fn assign(
    platform: &Arc<dyn Platform>,
    path: &Path,
    speaker_id: &str,
    naming: Naming,
) -> Result<TranscriptVm, IpcError> {
    let drive = voices_for(platform, path).ok_or_else(|| {
        refused(if is_from_elsewhere(path) {
            NO_VOICES_IN_ITS_DOMAIN
        } else {
            NO_VOICES_DRIVE
        })
    })?;
    let snapshot = read_transcript(path).map_err(refused)?;
    let speaker = snapshot.speaker(speaker_id).cloned().ok_or_else(|| {
        refused(format!(
            "That speaker is no longer in the transcript ({speaker_id})."
        ))
    })?;
    // Cut (and embed) before anything is written: a clip that cannot be had
    // costs the bank a sample, never a half-made person.
    let sample = cut_sample(platform, &drive, path, &speaker);
    let assigned = {
        let _writing = lock(&TRANSCRIPT_WRITES);
        let (person, plan) = plan_assignment(
            Bank::load(&drive.root),
            naming,
            sample,
            &snapshot.engine.embedding,
            speaker.id == SELF_SPEAKER_ID,
        )?;
        commit_assignment_locked(path, speaker_id, &person, &drive.root, &plan)?
    };
    Ok(transcript_vm(platform, path, assigned))
}

/// The one bank edit an assign makes ([`Bank::plan_confirmation`]):
/// confirming the microphone's own speaker (`ME`) makes that person self.
/// What the plan left out is logged; the person still lands.
fn plan_assignment(
    bank: Bank,
    naming: Naming,
    sample: Option<VoiceSample>,
    model: &str,
    me: bool,
) -> Result<(Person, BankPlan), IpcError> {
    let confirmation = bank
        .plan_confirmation(naming, sample, model, me)
        .map_err(|error| refused(error.to_string()))?;
    for reason in &confirmation.left_out {
        tracing::warn!(person = %confirmation.person.id, %reason, "transcription: part of a confirmation was not stored");
    }
    Ok((confirmation.person, confirmation.plan))
}

/// The transcript half of an assign, under [`TRANSCRIPT_WRITES`]: the
/// transcript is read again, so an edit that landed while the clip was being
/// cut is kept, and a speaker merged away meanwhile writes nothing — neither
/// the bank nor the transcript.
#[cfg_attr(not(test), allow(dead_code))]
fn commit_assignment(
    path: &Path,
    speaker_id: &str,
    person: &Person,
    bank_root: &Path,
    plan: &BankPlan,
) -> Result<Transcript, IpcError> {
    let _writing = lock(&TRANSCRIPT_WRITES);
    commit_assignment_locked(path, speaker_id, person, bank_root, plan)
}

fn commit_assignment_locked(
    path: &Path,
    speaker_id: &str,
    person: &Person,
    bank_root: &Path,
    plan: &BankPlan,
) -> Result<Transcript, IpcError> {
    // Refuse if `person` (or any person touched by `plan.writes`, e.g. an old
    // `self` person cleared by `set_self`) was tombstoned meanwhile (`INV-5`).
    let fresh_bank = Bank::load(bank_root);
    let dead: std::collections::HashSet<&str> = fresh_bank
        .tombstones
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    if dead.contains(person.id.as_str())
        || plan.writes.iter().any(|write| {
            write
                .rel_path
                .strip_prefix("people/")
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|id| dead.contains(id))
        })
    {
        return Err(refused("This person was forgotten."));
    }
    let fresh = read_transcript(path).map_err(refused)?;
    let assigned =
        assign_speaker(fresh, speaker_id, person).map_err(|error| refused(error.to_string()))?;
    execute_plan(bank_root, plan).map_err(refused)?;
    write_transcript(path, &markdown_path(path), &assigned).map_err(refused)?;
    Ok(assigned)
}

/// Only a job with a progress channel was requested by a person. Reading
/// this must not start the lazy worker.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn requested() -> bool {
    LazyLock::get(&JOBS).is_some_and(|jobs| lock(&jobs.cancels).values().any(|job| job.requested))
}

/// Whether a transcription job is queued or running.
pub(crate) fn busy() -> bool {
    !lock(&JOBS.cancels).is_empty()
}

/// Whether the models a job loads are here and whole, the ones picked in Settings among
/// them: what [`load_models`] asks. Asked of the disk alone, since a window attached to
/// keeperd does not know what the organisation publishes now.
pub(crate) fn ready(data_dir: &Path) -> bool {
    let root = models_root(data_dir);
    model_set(data_dir).is_ok_and(|set| model_files::missing(&root, &set).is_empty())
        && keeper_settings::models::ready_digest(&root, model_files::TRANSCRIPTION_GROUP).is_some()
}

/// Whether there is a transcript of the recording in `folder`, under its folder's name
/// or its audio's.
pub(crate) fn has_transcript(folder: &Path) -> bool {
    existing_transcript(folder).is_some()
        || SessionManifest::load(folder).is_ok_and(|session| {
            session
                .segments
                .iter()
                .any(|segment| existing_transcript(&folder.join(&segment.file)).is_some())
        })
}

/// Whether the audio of the recording from elsewhere in `folder` is on this disk.
pub(crate) fn audio_is_here(folder: &Path) -> bool {
    SessionManifest::load(folder)
        .is_ok_and(|session| session.outside().is_some_and(|outside| outside.audio_here))
}

/// Whether `name` is one a recording's transcript is written under.
pub(crate) fn is_transcript_name(name: &str) -> bool {
    [SESSION_TRANSCRIPT_JSON, SESSION_TRANSCRIPT_MD].contains(&name)
}

/// Held while transcripts are looked at and removed: no correction and no job writes
/// one meanwhile.
pub(crate) fn transcript_writes() -> MutexGuard<'static, ()> {
    lock(&TRANSCRIPT_WRITES)
}

/// The speaker's clip, cut from the media it was heard in, with its
/// embedding (the transcript's, or the engine's for the microphone and any
/// speaker without one). Every "cannot" — no clip long enough, a machine
/// that cannot decode, media moved or turned into a pointer, a clip too
/// quiet — is a log line and no sample: the name still lands.
fn cut_sample(
    platform: &Arc<dyn Platform>,
    drive: &VoicesDrive,
    transcript_path: &Path,
    speaker: &keeper_recordings::transcription::Speaker,
) -> Option<VoiceSample> {
    let Some(clip) = speaker.clip.as_ref() else {
        tracing::info!(speaker = %speaker.id, "transcription: no clip long enough to keep for this speaker");
        return None;
    };
    if availability().is_err() {
        tracing::info!(
            "transcription: this machine cannot cut a voice clip; the bank is unchanged"
        );
        return None;
    }
    let engine = platform_engine();
    let dir = transcript_path.parent().unwrap_or_else(|| Path::new(""));
    let media = dir.join(&clip.file);
    let track = clip.track.map_or(TrackSelect::MixAll, TrackSelect::Index);
    let samples = match engine.decode(&media, track, Some((clip.start, clip.end))) {
        Ok(samples) => samples,
        Err(error) => {
            tracing::warn!(speaker = %speaker.id, %error, "transcription: the voice clip could not be cut; the bank is unchanged");
            return None;
        }
    };
    let embedding = match &speaker.embedding {
        Some(vector) => Some(vector.clone()),
        // The engine is one queue: embedding now would wait behind the job.
        None if busy() => {
            tracing::info!(speaker = %speaker.id, "transcription: a job holds the engine; the clip is kept and embedded by the next job");
            None
        }
        None => match embed_now(engine.as_ref(), platform, &samples) {
            Ok(Some(vector)) => Some(vector),
            Ok(None) => {
                tracing::info!(speaker = %speaker.id, "transcription: the clip is too quiet to recognize anyone by");
                return None;
            }
            Err(error) => {
                tracing::warn!(speaker = %speaker.id, %error, "transcription: the voice clip could not be embedded; the bank is unchanged");
                return None;
            }
        },
    };
    Some(VoiceSample {
        wav: wav_bytes(&samples),
        embedding,
        source: SampleSource {
            transcript: drive_relative(&drive.local_path, transcript_path),
            start: clip.start,
            end: clip.end,
        },
    })
}

fn embed_now(
    engine: &dyn SpeechEngine,
    platform: &Arc<dyn Platform>,
    samples: &[f32],
) -> Result<Option<Vec<f32>>, String> {
    let dir = platform.data_dir().map_err(|error| error.to_string())?;
    load_models(engine, &dir)?;
    engine.embed(samples).map_err(|error| error.to_string())
}

/// `path` relative to the drive, `/`-joined; the bare name when it is not
/// inside the drive (media from another place, a bank on the first drive).
fn drive_relative(local_path: &Path, path: &Path) -> String {
    match path.strip_prefix(local_path) {
        Ok(relative) => relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// Commands: the voices bank and the dictionary
// ---------------------------------------------------------------------------

fn people(platform: &Arc<dyn Platform>, drive: &VoicesDrive) -> Result<Vec<PersonVm>, IpcError> {
    let model = embedding_model(&data_dir(platform.as_ref())?).map_err(refused)?;
    Ok(PersonVm::list(&Bank::load(&drive.root), &model))
}

/// Plan one bank edit off the main thread, execute it, answer the people as
/// they now are.
async fn edit_people(
    platform: Arc<dyn Platform>,
    profile_id: String,
    plan: impl FnOnce(&Bank) -> Result<BankPlan, BankError> + Send + 'static,
) -> Result<Vec<PersonVm>, IpcError> {
    off_main(move || {
        let drive = drive_by_id(&platform, &profile_id)?;
        {
            let _writing = lock(&TRANSCRIPT_WRITES);
            let bank = Bank::load(&drive.root);
            let plan = plan(&bank).map_err(|error| refused(error.to_string()))?;
            execute_plan(&drive.root, &plan).map_err(refused)?;
        }
        people(&platform, &drive)
    })
    .await
}

#[tauri::command]
pub async fn voices_people(
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<Vec<PersonVm>, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let drive = drive_by_id(&platform, &profile_id)?;
        people(&platform, &drive)
    })
    .await
}

#[tauri::command]
pub async fn voices_person_rename(
    state: State<'_, AppState>,
    profile_id: String,
    person_id: String,
    name: String,
) -> Result<Vec<PersonVm>, IpcError> {
    edit_people(Arc::clone(&state.platform), profile_id, move |bank| {
        bank.rename_person(&person_id, &name)
    })
    .await
}

#[tauri::command]
pub async fn voices_person_delete(
    state: State<'_, AppState>,
    profile_id: String,
    person_id: String,
) -> Result<Vec<PersonVm>, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || {
        let drive = drive_by_id(&platform, &profile_id)?;
        let report = {
            let _writing = lock(&TRANSCRIPT_WRITES);
            keeper_recordings::transcription::forget_person_in_drive(
                &drive.local_path,
                &drive.subfolder,
                &person_id,
            )
            .map_err(|error| refused(error.to_string()))?
        };
        for rel in &report.rewritten_transcript_paths {
            if let Ok(path) = keeper_paths::lexical_join(&drive.local_path, rel) {
                announce_written(&path);
            }
        }
        people(&platform, &drive)
    })
    .await
}

#[tauri::command]
pub async fn voices_person_set_self(
    state: State<'_, AppState>,
    profile_id: String,
    person_id: String,
) -> Result<Vec<PersonVm>, IpcError> {
    edit_people(Arc::clone(&state.platform), profile_id, move |bank| {
        bank.set_self(&person_id)
    })
    .await
}

#[tauri::command]
pub async fn voices_people_merge(
    state: State<'_, AppState>,
    profile_id: String,
    from_id: String,
    into_id: String,
) -> Result<Vec<PersonVm>, IpcError> {
    edit_people(Arc::clone(&state.platform), profile_id, move |bank| {
        bank.merge_people(&from_id, &into_id)
    })
    .await
}

fn terms(drive: &VoicesDrive) -> Vec<DictionaryTermVm> {
    Bank::load(&drive.root)
        .terms
        .iter()
        .map(DictionaryTermVm::from)
        .collect()
}

/// Plan one dictionary edit off the main thread, execute it, answer the
/// terms as they now are.
async fn edit_terms(
    platform: Arc<dyn Platform>,
    profile_id: String,
    plan: impl FnOnce(&Bank) -> Result<BankPlan, BankError> + Send + 'static,
) -> Result<Vec<DictionaryTermVm>, IpcError> {
    off_main(move || {
        let drive = drive_by_id(&platform, &profile_id)?;
        let bank = Bank::load(&drive.root);
        let plan = plan(&bank).map_err(|error| refused(error.to_string()))?;
        execute_plan(&drive.root, &plan).map_err(refused)?;
        Ok(terms(&drive))
    })
    .await
}

#[tauri::command]
pub async fn dictionary_terms(
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<Vec<DictionaryTermVm>, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_main(move || Ok(terms(&drive_by_id(&platform, &profile_id)?))).await
}

#[tauri::command]
pub async fn dictionary_term_save(
    state: State<'_, AppState>,
    profile_id: String,
    id: Option<String>,
    text: String,
    aliases: Vec<String>,
) -> Result<Vec<DictionaryTermVm>, IpcError> {
    edit_terms(Arc::clone(&state.platform), profile_id, move |bank| {
        plan_save_term(&bank.terms, id.as_deref(), &text, &aliases).map(|(_, plan)| plan)
    })
    .await
}

#[tauri::command]
pub async fn dictionary_term_delete(
    state: State<'_, AppState>,
    profile_id: String,
    id: String,
) -> Result<Vec<DictionaryTermVm>, IpcError> {
    edit_terms(Arc::clone(&state.platform), profile_id, move |bank| {
        plan_delete_term(&bank.terms, &id)
    })
    .await
}

#[tauri::command]
pub async fn dictionary_accept_suggestion(
    state: State<'_, AppState>,
    profile_id: String,
    from: String,
    to: String,
) -> Result<Vec<DictionaryTermVm>, IpcError> {
    edit_terms(Arc::clone(&state.platform), profile_id, move |bank| {
        plan_accept_suggestion(&bank.terms, &from, &to).map(|(_, plan)| plan)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(id: &str, local: &str) -> VoicesDrive {
        VoicesDrive {
            profile_id: id.to_owned(),
            name: id.to_owned(),
            local_path: PathBuf::from(local),
            root: PathBuf::from(local).join("voices"),
            subfolder: "voices".to_owned(),
        }
    }

    #[test]
    fn media_uses_the_deepest_voices_drive_holding_it_else_the_first() {
        let drives = || {
            vec![
                drive("tgdrive", "/Volumes/merope/tgdrive"),
                drive("neura", "/Volumes/merope/neuradrive"),
                drive("nested", "/Volumes/merope/neuradrive/70-comms"),
            ]
        };
        let pick =
            |path: &str| drive_for_path(drives(), Path::new(path)).map(|drive| drive.profile_id);
        assert_eq!(
            pick("/Volumes/merope/neuradrive/40-media/call.mov").as_deref(),
            Some("neura")
        );
        assert_eq!(
            pick("/Volumes/merope/neuradrive/70-comms/meetings/a/transcript.json").as_deref(),
            Some("nested")
        );
        assert_eq!(
            pick("/Users/t/Downloads/talk.mp3").as_deref(),
            Some("tgdrive")
        );
        // A sibling whose name only starts like a drive is not inside it.
        assert_eq!(
            pick("/Volumes/merope/tgdrive-light/x.m4a").as_deref(),
            Some("tgdrive")
        );
        assert!(drive_for_path(Vec::new(), Path::new("/x.mov")).is_none());
    }

    #[test]
    fn the_bank_executor_refuses_a_path_that_could_leave_the_bank() {
        let root = Path::new("/drive/voices");
        assert_eq!(
            bank_path(root, "people/01J.json").expect("plain"),
            root.join("people/01J.json")
        );
        for bad in [
            "",
            "../people/x.json",
            "/etc/passwd",
            "people/../../x",
            "./x",
        ] {
            assert!(bank_path(root, bad).is_err(), "{bad:?} must be refused");
        }
    }

    const UNTOUCHED: &str = r#"{"version":1,"source":{"kind":"file","files":["call.mov"]},"createdAt":"","engine":{"asr":"a","diarizer":"d","embedding":"e"},"language":"auto","duration":1,"speakers":[{"id":"S1","origin":"mixed","personId":null,"name":null,"status":"auto","score":0.8,"candidates":[],"embedding":null,"clip":null}],"utterances":[{"id":"u1","speaker":"S1","start":0,"end":1,"text":"hi","asrText":"hi","edited":false,"words":[]}],"dictionaryApplied":[]}"#;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("keeper-transcribe-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn a_corrected_transcript_is_refused_and_an_untouched_one_is_replaced() {
        let dir = scratch();
        let json = dir.join("call.mov.transcript.json");
        assert!(refuse_overwrite(&json).is_ok(), "nothing there yet");

        std::fs::write(&json, UNTOUCHED).expect("write");
        assert!(
            refuse_overwrite(&json).is_ok(),
            "an untouched transcript is ours to replace"
        );

        for (corrected, why) in [
            (
                UNTOUCHED.replace("\"edited\":false", "\"edited\":true"),
                "an edit is theirs",
            ),
            (
                UNTOUCHED.replace("\"status\":\"auto\"", "\"status\":\"confirmed\""),
                "a confirmed speaker is theirs",
            ),
            (
                UNTOUCHED.replace("{\"version\":1,", "{\"version\":1,\"corrected\":true,"),
                "a merge, a move or a label is theirs too",
            ),
            (
                "not json".to_owned(),
                "an unreadable transcript is never overwritten blind",
            ),
        ] {
            std::fs::write(&json, corrected).expect("write");
            assert!(
                matches!(refuse_overwrite(&json), Err(Stop::Kept(_))),
                "{why}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The start-of-job check is minutes old when the job writes: a
    /// correction made in between must survive the job's write.
    #[test]
    fn a_job_never_writes_over_a_correction_made_while_it_ran() {
        let dir = scratch();
        let json = dir.join("call.mov.transcript.json");
        let md = markdown_path(&json);
        let heard = Transcript::from_json(UNTOUCHED).expect("transcript");
        assert!(write_fresh_transcript(&json, &md, &heard, false).is_ok());

        let (edited, _) =
            edit_utterance(read_transcript(&json).expect("read"), "u1", "hello there")
                .expect("edit");
        write_transcript(&json, &md, &edited).expect("the correction lands mid-job");
        assert!(matches!(
            write_fresh_transcript(&json, &md, &heard, false),
            Err(Stop::Kept(_))
        ));
        assert_eq!(
            read_transcript(&json).expect("read").utterances[0].text,
            "hello there",
            "the correction survives the job"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A job's steps before its write never touch the platform.
    struct NoPlatform;

    impl Platform for NoPlatform {
        fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
            unreachable!()
        }
        fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
        fn keychain_get(&self, _: &str) -> Result<Option<String>, keeper_core::error::CoreError> {
            unreachable!()
        }
        fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
        fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
        fn notify(
            &self,
            _: &str,
            _: &str,
            _: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
        fn sidecar_path(&self, _: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
            unreachable!()
        }
        fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
        fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
            unreachable!()
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn safe_to_close_only_blocks_on_requested_transcription() {
        let mut job = replace_job(Path::new("call.mov"), false);
        lock(&JOBS.cancels).insert(job.id.clone(), job.queued());
        assert!(!requested());
        job.channel = Some(Channel::new(|_| Ok(())));
        lock(&JOBS.cancels).insert(job.id.clone(), job.queued());
        assert!(requested());
        lock(&JOBS.cancels).remove(&job.id);
        assert!(!requested());
    }

    fn replace_job(target: &Path, cancelled: bool) -> Job {
        Job {
            id: "transcribe-test".to_owned(),
            target: target.to_owned(),
            channel: None,
            replace: true,
            arriving: None,
            cancel: Arc::new(AtomicBool::new(cancelled)),
            platform: Arc::new(NoPlatform),
            progress: Mutex::new(Progress::new()),
        }
    }

    /// "Transcribe again": the person's corrections are replaced only by a
    /// job that reaches its write — one cancelled on the way leaves the old
    /// transcript and its markdown exactly as they were.
    #[test]
    fn a_replace_job_writes_over_corrections_and_a_cancelled_one_keeps_them() {
        let dir = scratch();
        let json = dir.join("call.mov.transcript.json");
        let md = markdown_path(&json);
        let heard = Transcript::from_json(UNTOUCHED).expect("transcript");
        let (edited, _) = edit_utterance(heard.clone(), "u1", "hello there").expect("edit");
        write_transcript(&json, &md, &edited).expect("the corrected transcript");
        let corrected_md = std::fs::read_to_string(&md).expect("md");

        assert!(matches!(
            finish(&replace_job(&json, true), &json, &md, &heard, 1),
            Err(Stop::Cancelled)
        ));
        assert_eq!(
            read_transcript(&json).expect("read").utterances[0].text,
            "hello there"
        );
        assert_eq!(std::fs::read_to_string(&md).expect("md"), corrected_md);

        assert!(finish(&replace_job(&json, false), &json, &md, &heard, 1).is_ok());
        let replaced = read_transcript(&json).expect("read");
        assert_eq!(replaced.utterances[0].text, "hi");
        assert!(!replaced.is_corrected());
        assert_eq!(
            std::fs::read_to_string(&md).expect("md"),
            render::markdown(&heard)
        );

        std::fs::write(&json, "not json").expect("unreadable");
        assert!(
            finish(&replace_job(&json, false), &json, &md, &heard, 1).is_ok(),
            "an unreadable transcript is replaced when the person asks"
        );
        assert_eq!(
            read_transcript(&json).expect("read").utterances[0].text,
            "hi"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An after-recording job queued for a recording removed before it ran
    /// ends quietly: gone, not failed.
    #[test]
    fn a_job_whose_recording_was_removed_ends_quietly() {
        let missing = scratch().join("removed-session");
        assert!(matches!(
            transcribe(&replace_job(&missing, false)),
            Err(Stop::Gone)
        ));
    }

    /// An assign cuts its clip from a snapshot, then records the person on
    /// the transcript as it is by then: an edit made meanwhile stays, and a
    /// speaker that has gone meanwhile writes nothing anywhere.
    #[test]
    fn an_assign_keeps_an_edit_made_while_its_clip_was_cut() {
        let dir = scratch();
        let json = dir.join("call.mov.transcript.json");
        let root = dir.join("voices");
        std::fs::write(&json, UNTOUCHED).expect("write");
        let (person, plan) = plan_assignment(
            Bank::load(&root),
            Naming::New("Anna".to_owned()),
            None,
            "e",
            false,
        )
        .expect("plan");

        assert!(commit_assignment(&json, "S9", &person, &root, &plan).is_err());
        assert!(
            Bank::load(&root).people.is_empty(),
            "a speaker that is gone makes no person"
        );

        let (edited, _) =
            edit_utterance(read_transcript(&json).expect("read"), "u1", "hello there")
                .expect("edit");
        write_transcript(&json, &markdown_path(&json), &edited).expect("edit lands");
        commit_assignment(&json, "S1", &person, &root, &plan).expect("assign");
        let on_disk = read_transcript(&json).expect("read");
        assert_eq!(on_disk.utterances[0].text, "hello there");
        assert_eq!(
            on_disk.speaker("S1").and_then(|s| s.person_id.clone()),
            Some(person.id.clone())
        );
        assert!(Bank::load(&root).person(&person.id).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample(start: f64, embedding: Option<Vec<f32>>) -> VoiceSample {
        VoiceSample {
            wav: wav_bytes(&[0.1; 1600]),
            embedding,
            source: SampleSource {
                transcript: "call.mov.transcript.json".to_owned(),
                start,
                end: start + 3.0,
            },
        }
    }

    /// A new person and their voice land as one plan; a voice that could not
    /// be had still names the person; a voice heard while a job holds the
    /// engine is kept for the next job to embed.
    #[test]
    fn a_new_person_and_their_voice_are_one_plan() {
        let dir = scratch();
        let root = dir.join("voices");
        let model = "wespeaker";

        let (anna, plan) = plan_assignment(
            Bank::load(&root),
            Naming::New("Anna".to_owned()),
            Some(sample(1.0, Some(vec![1.0, 0.0, 0.0]))),
            model,
            false,
        )
        .expect("plan");
        execute_plan(&root, &plan).expect("execute");
        let bank = Bank::load(&root);
        assert_eq!(bank.person(&anna.id).map(|p| p.name.as_str()), Some("Anna"));
        assert_eq!(bank.sample_facts(&anna.id, model), (1, true));

        let (bob, plan) = plan_assignment(
            Bank::load(&root),
            Naming::New("Bob".to_owned()),
            None,
            model,
            false,
        )
        .expect("plan");
        execute_plan(&root, &plan).expect("execute");
        assert_eq!(Bank::load(&root).sample_facts(&bob.id, model), (0, false));

        let (_, plan) = plan_assignment(
            Bank::load(&root),
            Naming::Existing(bob.id.clone()),
            Some(sample(9.0, None)),
            model,
            false,
        )
        .expect("plan");
        execute_plan(&root, &plan).expect("execute");
        let bank = Bank::load(&root);
        assert_eq!(bank.sample_facts(&bob.id, model), (1, false));
        assert_eq!(
            bank.missing_embeddings(model).len(),
            1,
            "the next job embeds the kept clip"
        );

        assert!(plan_assignment(
            Bank::load(&root),
            Naming::Existing("01NOBODY".to_owned()),
            None,
            model,
            false
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An engine that hears nothing and embeds every clip alike.
    struct EmbedOnly;

    impl SpeechEngine for EmbedOnly {
        fn availability(&self) -> Result<(), EngineUnavailable> {
            Ok(())
        }
        fn load(&self, _: &Path, _: &ModelSet) -> Result<(), EngineError> {
            Ok(())
        }
        fn audio_tracks(&self, _: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
            AbsentEngine::refused()
        }
        fn decode(
            &self,
            _: &Path,
            _: TrackSelect,
            _: Option<(f64, f64)>,
        ) -> Result<Vec<f32>, EngineError> {
            AbsentEngine::refused()
        }
        fn transcribe(
            &self,
            _: &[f32],
            _: TranscriptionLanguage,
        ) -> Result<AsrOutput, EngineError> {
            AbsentEngine::refused()
        }
        fn diarize(&self, _: &[f32]) -> Result<DiarOutput, EngineError> {
            AbsentEngine::refused()
        }
        fn embed(&self, _: &[f32]) -> Result<Option<Vec<f32>>, EngineError> {
            Ok(Some(vec![0.0, 1.0, 0.0]))
        }
    }

    #[test]
    fn a_clip_kept_while_a_job_ran_is_embedded_by_the_next_job_once() {
        let dir = scratch();
        let root = dir.join("voices");
        let model = "wespeaker";
        let (bob, plan) = plan_assignment(
            Bank::load(&root),
            Naming::New("Bob".to_owned()),
            Some(sample(2.0, None)),
            model,
            false,
        )
        .expect("plan");
        execute_plan(&root, &plan).expect("execute");

        let job = replace_job(&dir, false);
        // Round 9 (P1 #6): an unauthorized arrival job MUST abort re_embed_bank
        // with Stop::GaveWay and write ZERO voice embeddings to disk.
        let mut unauthorized_job = replace_job(&dir, false);
        unauthorized_job.platform = Arc::new(ArrivalTestPlatform(dir.clone()));
        unauthorized_job.arriving = Some(Arriving {
            device: "01JUNAUTHORIZEDDEV00000000".to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: crate::account_move::PreviewPrincipal::SignedIn(
                crate::account_ipc::preview_subject_hash("https://id.example", "alice"),
            ),
            account_gen: crate::account_ipc::account_generation(),
        });
        assert!(matches!(
            re_embed_bank(
                &EmbedOnly,
                &root,
                &Bank::load(&root),
                model,
                &unauthorized_job
            ),
            Err(Stop::GaveWay)
        ));
        assert!(
            !Bank::load(&root).missing_embeddings(model).is_empty(),
            "unauthorized arrival job must write zero voice embeddings"
        );

        assert!(matches!(
            re_embed_bank(&EmbedOnly, &root, &Bank::load(&root), model, &job),
            Ok(true)
        ));
        let bank = Bank::load(&root);
        assert_eq!(bank.sample_facts(&bob.id, model), (1, true));
        assert!(bank.missing_embeddings(model).is_empty());
        assert!(
            matches!(
                re_embed_bank(&EmbedOnly, &root, &bank, model, &job),
                Ok(false)
            ),
            "nothing is left to embed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_re_embed_leaves_a_file_another_device_wrote_alone() {
        let dir = scratch();
        let root = dir.join("voices");
        std::fs::create_dir_all(root.join("embeddings")).expect("dir");
        std::fs::write(root.join("embeddings/a.json"), "theirs").expect("theirs");
        let write = |rel: &str| keeper_recordings::transcription::BankWrite {
            rel_path: rel.to_owned(),
            bytes: b"ours".to_vec(),
        };
        let plan = BankPlan {
            writes: vec![write("embeddings/a.json"), write("embeddings/b.json")],
            deletes: Vec::new(),
        };
        execute_plan(&root, &only_absent(&root, plan)).expect("execute");
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).expect("read");
        assert_eq!(read("embeddings/a.json"), "theirs");
        assert_eq!(read("embeddings/b.json"), "ours");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_staging_file_is_never_committed_and_never_shared() {
        let excludes = keeper_folder::exclude::ExcludeSet::new(&[]).expect("excludes");
        let dir = Path::new("/drive/70-comms/meeting");
        let first = staging_path(dir);
        let second = staging_path(dir);
        assert_ne!(
            first, second,
            "two writers to one target get two temporaries"
        );
        for temp in [&first, &second] {
            let relative = temp.strip_prefix("/drive").expect("inside the drive");
            assert!(
                excludes.is_excluded(relative),
                "{} would be committed",
                relative.display()
            );
        }
    }

    /// Readiness wins over a fetch in flight (every sync starts one), and a
    /// set that is all here but not what the account holds is not Ready.
    #[test]
    fn models_that_are_here_and_current_are_ready_even_mid_fetch() {
        let state = |missing: &[&str], current, fetch, account| {
            models_state(
                missing.iter().map(|m| (*m).to_owned()).collect(),
                current,
                fetch,
                account,
            )
            .state
        };
        assert_eq!(state(&[], true, Fetch::Fetching, true), ModelsState::Ready);
        assert_eq!(
            state(&[], true, Fetch::Failed("x".to_owned()), true),
            ModelsState::Ready
        );
        assert_eq!(
            state(&[], false, Fetch::Fetching, true),
            ModelsState::Fetching
        );
        assert_eq!(state(&[], false, Fetch::Idle, true), ModelsState::Missing);
        assert_eq!(
            state(&["asr/x"], false, Fetch::Idle, true),
            ModelsState::Missing
        );
        assert_eq!(
            state(&["asr/x"], false, Fetch::Failed("x".to_owned()), true),
            ModelsState::Failed
        );
        assert_eq!(
            state(&["asr/x"], false, Fetch::Idle, false),
            ModelsState::NoAccount
        );
    }

    #[test]
    fn a_fetch_that_dies_lets_the_next_one_start() {
        let first = begin_fetch().expect("nothing is fetching yet");
        assert!(begin_fetch().is_none(), "one fetch at a time");
        let died = std::thread::spawn(move || {
            let _held = first;
            panic!("the fetch task died");
        })
        .join();
        assert!(died.is_err());
        let next = begin_fetch();
        assert!(next.is_some(), "a dead fetch holds nothing");
        drop(next);
        assert_eq!(*lock(&FETCH), Fetch::Idle);
    }

    #[test]
    fn a_transcripts_markdown_twin_sits_beside_it() {
        assert_eq!(
            markdown_path(Path::new("/s/2026-09-28 1400/transcript.json")),
            PathBuf::from("/s/2026-09-28 1400/transcript.md")
        );
        assert_eq!(
            markdown_path(Path::new("/d/call.mov.transcript.json")),
            PathBuf::from("/d/call.mov.transcript.md")
        );
    }

    #[test]
    fn t2b_voices_drive_of_held_resolves_a_files_drive_and_skips_one_without_voices_role() {
        let world = crate::files_drives::tests::World::new();
        let dev = crate::files_drives::tests::device(&world, "ana.1", false);
        assert!(dev.held.id().starts_with("files-"));

        let drive = VoicesDrive::of_held(&dev.held).expect("voices drive");
        assert_eq!(drive.profile_id, dev.held.id());
        assert_eq!(drive.name, dev.held.drive);
        assert_eq!(drive.local_path, dev.held.folder);
        assert_eq!(drive.root, dev.held.folder.join("70-comms/voices"));
        assert_eq!(drive.subfolder, "70-comms/voices");

        let mut without_voices = dev.held.clone();
        without_voices.roles = keeper_files_api::roles::DriveRoles::default();
        assert!(VoicesDrive::of_held(&without_voices).is_none());
    }

    /// INV-1: whoever is known in another domain is not named in a recording that
    /// arrived in this one, and one that lies in no drive has nobody's voices.
    #[test]
    fn a_recording_from_elsewhere_hears_only_its_own_domains_voices() {
        let world = crate::files_drives::tests::World::new();
        let dev = crate::files_drives::tests::device(&world, "ana.1", false);
        let own = dev.held.clone();
        let mut other = own.clone();
        other.domain = "another".to_owned();
        other.folder = own.folder.with_file_name("another-drive");
        let inside = own.folder.join("media/recordings/one");
        let named = |held: &[crate::files_drives::HeldDrive], target: &Path| {
            voices_of_its_domain(held, target)
                .into_iter()
                .map(|drive| drive.local_path)
                .collect::<Vec<_>>()
        };
        let both = [other.clone(), own.clone()];
        assert_eq!(named(&both, &inside), std::slice::from_ref(&own.folder));

        let mut silent = own.clone();
        silent.roles = keeper_files_api::roles::DriveRoles::default();
        assert!(named(&[other, silent], &inside).is_empty());
        assert!(named(&both, Path::new("/elsewhere/one")).is_empty());
    }

    /// Queued behind a person's job on the same recording, it finds that one's transcript.
    #[test]
    fn a_job_nobody_asked_for_leaves_a_transcript_that_is_there_by_now() {
        let dir = scratch();
        std::fs::write(dir.join(SESSION_TRANSCRIPT_JSON), UNTOUCHED).expect("write");
        let mut job = replace_job(&dir, false);
        job.replace = false;
        job.arriving = Some(Arriving {
            device: "desk".to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: crate::account_move::PreviewPrincipal::SignedIn(
                crate::account_ipc::preview_subject_hash("https://id.example", "alice"),
            ),
            account_gen: crate::account_ipc::account_generation(),
        });
        assert!(matches!(transcribe(&job), Err(Stop::GaveWay)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ArrivalTestPlatform(PathBuf);

    impl Platform for ArrivalTestPlatform {
        fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
            Ok(self.0.clone())
        }
        fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
        fn keychain_get(&self, _: &str) -> Result<Option<String>, keeper_core::error::CoreError> {
            Ok(None)
        }
        fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
        fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
        fn notify(
            &self,
            _: &str,
            _: &str,
            _: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
            Ok(self.0.clone())
        }
        fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
            Ok(())
        }
    }

    /// Round 9 (P1 #6): a queued arrival job whose principal/consent is no
    /// longer authorized MUST fail `job.check()` and `transcribe(&job)` with
    /// `Stop::GaveWay` BEFORE loading audio, models, or re-embedding voice
    /// banks (even when no transcript exists yet).
    #[test]
    fn queued_arrival_job_gives_way_before_processing_when_unauthorized() {
        let dir = scratch();
        std::fs::write(dir.join("audio.mp3"), b"audio").expect("write audio");
        let mut job = replace_job(&dir, false);
        job.platform = Arc::new(ArrivalTestPlatform(dir.clone()));
        job.replace = false;
        job.arriving = Some(Arriving {
            device: "01JUNAUTHORIZEDDEV00000000".to_owned(),
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            principal: crate::account_move::PreviewPrincipal::SignedIn(
                crate::account_ipc::preview_subject_hash("https://id.example", "alice"),
            ),
            account_gen: crate::account_ipc::account_generation(),
        });
        assert!(
            matches!(job.check(), Err(Stop::GaveWay)),
            "Job::check must give way immediately for an unauthorized arrival"
        );
        assert!(
            matches!(transcribe(&job), Err(Stop::GaveWay)),
            "transcribe() must give way BEFORE engine/model/audio processing when unauthorized"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The viewer and an assignment ask as the job does: which files are such a
    /// recording's, also once its source took it back.
    #[test]
    fn a_transcript_of_a_recording_from_elsewhere_is_known_as_one() {
        let dir = scratch();
        let transcript = dir.join(SESSION_TRANSCRIPT_JSON);
        let touch = |name: &str| std::fs::write(dir.join(name), "{}").expect("write");
        touch(SESSION_TRANSCRIPT_JSON);
        assert!(is_from_elsewhere(&transcript), "its recording is gone");
        touch("recording.json");
        let of_audio = dir.join("audio.mp3.transcript.json");
        for path in [&dir, &transcript, &of_audio] {
            assert!(is_from_elsewhere(path), "{}", path.display());
        }
        touch("manifest.json");
        for path in [&dir, &transcript, &of_audio] {
            assert!(!is_from_elsewhere(path), "{}", path.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
        let file = scratch().join("call.mov.transcript.json");
        assert!(!is_from_elsewhere(&file), "a file a person picked");
    }

    /// Its source may write another audio while the first is heard.
    #[test]
    fn a_recording_replaced_while_it_was_heard_is_noticed() {
        let dir = scratch();
        let write = |revision: u32, title: Option<&str>, audio: &[u8]| {
            let document = serde_json::json!({
                "schema": "keeper.recording.v1", "source": "omi", "source_id": "one",
                "revision": revision, "audio": "audio.mp3", "title": title,
                "recorded_at": "2026-10-20T14:03:07+02:00",
                "ended_at": "2026-10-20T14:41:55+02:00",
                "duration_ms": 1000, "time_quality": "good",
            });
            std::fs::write(dir.join("audio.mp3"), audio).expect("audio");
            std::fs::write(dir.join("recording.json"), document.to_string()).expect("document");
            Heard::of(&dir)
        };
        let before = write(1, None, b"sound");
        assert_eq!(before.id.as_deref(), Some("outside.omi.one"));
        assert_eq!(write(1, Some("Harbor walk"), b"sound"), before);
        assert_ne!(write(2, None, b"sound"), before);
        assert_ne!(write(1, None, b"another sound"), before);

        assert!(audio_is_here(&dir));
        assert!(!has_transcript(&dir));
        std::fs::write(dir.join("audio.mp3.transcript.json"), "{}").expect("write");
        assert!(has_transcript(&dir), "of the audio alone");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
