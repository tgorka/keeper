//! Audio recording as the river map asks for it (epic-journey-places, story 5): what
//! can be recorded here and into which drives, a start into one of them, and the pause.
//!
//! The session is `ipc.rs`'s, whole: the same folder and template, manifest, disk guard,
//! recovery and archive as a screen recording's ([`ipc::start_recording_session`]). Only
//! who records differs: on Linux [`crate::recorder_linux`], which can pause; on a Mac the
//! `keeper-rec` sidecar's audio-only target, which cannot. Finishing, reading and
//! dismissing a session are `recording_stop`, `recording_status` and
//! `recording_acknowledge`, as ever.
//!
//! `capabilities.recording` keeps meaning screen recording: a machine can answer `false`
//! there and record audio here.

use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_core::error::CoreError;
use keeper_core::recording::{RecordingClock, RecordingEvent};
use keeper_core::telemetry::Telemetry;
use keeper_core::vm::{
    IpcError, RecordingAudioDestinationVm, RecordingAudioSetupVm, RecordingAudioSourceVm,
    RecordingAudioStartVm, RecordingClockVm, RecordingStatusVm, RecordingTargetVm,
};
use tauri::State;
use tokio::sync::{mpsc, oneshot};

use crate::ipc::{self, AppState, RecordingDestination, SessionStart};
use crate::transcribe_ipc::refused;

/// What the person asks of a live recording, each answered once it is done.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug)]
pub(crate) enum PauseCommand {
    /// Close what is being recorded and stop hearing. Paused already is done already.
    Pause(oneshot::Sender<Result<(), String>>),
    /// Hear again, in the same session. Recording already is done already.
    Resume(oneshot::Sender<Result<(), String>>),
}

/// The recorder's end of a [`PauseControl`].
pub(crate) type PauseRequests = mpsc::UnboundedReceiver<PauseCommand>;

/// How loud a recording is now: written by its recorder, read with each snapshot.
#[derive(Debug, Clone, Default)]
pub(crate) struct Loudness(Arc<Mutex<Meter>>);

#[derive(Debug, Default)]
struct Meter {
    level: Option<f64>,
    /// How loud the room is when nobody speaks, in decibels.
    quiet: Option<f64>,
}

impl Loudness {
    /// Nothing below this many decibels is told from silence.
    const FAINTEST: f64 = -60.0;
    /// The loudest a room may be and still count as quiet. A laptop's microphone turned
    /// up hisses at 30 below full scale; music that never pauses is not a quiet room.
    const LOUDEST_QUIET: f64 = -30.0;
    /// How fast the room is taken to have got louder, in decibels a reading: one in a
    /// second. A breath between two sentences sets it right again.
    const CREEP: f64 = 0.1;

    /// What is heard has this loudness, in decibels below full scale (0). They are even
    /// steps to an ear, so the level is they, from the room at its quietest up to all a
    /// file can hold: silence is near 0 and speech around the middle, whatever the
    /// microphone's gain is.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn hear(&self, decibels: f64) {
        let heard = decibels.clamp(Self::FAINTEST, 0.0);
        let mut meter = self.meter();
        let quiet = meter
            .quiet
            .map_or(heard, |quiet| heard.min(quiet + Self::CREEP))
            .min(Self::LOUDEST_QUIET);
        meter.quiet = Some(quiet);
        meter.level = Some(((heard - quiet) / -quiet).clamp(0.0, 1.0));
    }

    /// Nothing is listened to now.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn hush(&self) {
        self.meter().level = None;
    }

    pub(crate) fn now(&self) -> Option<f64> {
        self.meter().level
    }

    fn meter(&self) -> std::sync::MutexGuard<'_, Meter> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// How a session that can pause is asked to, and how loud it is. A session without one
/// is recorded elsewhere (a Mac's sidecar): it cannot pause and does not say.
#[derive(Debug, Clone)]
pub(crate) struct PauseControl {
    requests: mpsc::UnboundedSender<PauseCommand>,
    loudness: Loudness,
}

impl PauseControl {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn new() -> (Self, PauseRequests) {
        let (requests, asked) = mpsc::unbounded_channel();
        let loudness = Loudness::default();
        (Self { requests, loudness }, asked)
    }

    /// Where the recorder says how loud it is.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn loudness(&self) -> Loudness {
        self.loudness.clone()
    }

    /// Fill in how loud it is as the clock is read: only while something is recorded.
    pub(crate) fn read_level(&self, clock: &mut RecordingClockVm) {
        clock.level = clock
            .running_since_epoch_ms
            .and_then(|_| self.loudness.now());
    }

    pub(crate) async fn pause(&self) -> Result<(), String> {
        self.ask(PauseCommand::Pause).await
    }

    pub(crate) async fn resume(&self) -> Result<(), String> {
        self.ask(PauseCommand::Resume).await
    }

    async fn ask(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), String>>) -> PauseCommand,
    ) -> Result<(), String> {
        const ENDED: &str = "This recording has ended";
        let (done, answer) = oneshot::channel();
        self.requests
            .send(command(done))
            .map_err(|_| ENDED.to_owned())?;
        answer.await.unwrap_or_else(|_| Err(ENDED.to_owned()))
    }
}

/// A session's recorded time as its status snapshot carries it.
#[derive(Debug, Default)]
pub(crate) struct SessionClock {
    clock: RecordingClock,
    can_pause: bool,
    began: bool,
}

impl SessionClock {
    pub(crate) fn new(can_pause: bool) -> Self {
        Self {
            can_pause,
            ..Self::default()
        }
    }

    /// Fold an event the session machine accepted into the snapshot's clock.
    pub(crate) fn fold(&mut self, event: &RecordingEvent, status: &Mutex<RecordingStatusVm>) {
        self.clock.apply(event, ipc::epoch_ms_now());
        match event {
            RecordingEvent::CaptureStarted => self.began = true,
            RecordingEvent::Stopping
            | RecordingEvent::Finalized
            | RecordingEvent::Recovered
            | RecordingEvent::Failed { .. } => self.can_pause = false,
            _ => {}
        }
        if !self.began {
            return;
        }
        ipc::status_lock(status).clock = Some(RecordingClockVm {
            recorded_ms: self.clock.recorded_ms(),
            running_since_epoch_ms: self.clock.running_since_epoch_ms(),
            can_pause: self.can_pause,
            // Of the moment it is read ([`PauseControl::read_level`]), never of an event.
            level: None,
        });
    }
}

/// Whether this device can record audio, from what, and into which drives.
#[tauri::command]
pub async fn recording_audio_setup(
    state: State<'_, AppState>,
) -> Result<RecordingAudioSetupVm, IpcError> {
    let heard = hearable(&state).await;
    let data_dir = state.platform.data_dir().map_err(ipc::to_ipc_error)?;
    let (destinations, last_profile_id) = ipc::off_async_runtime(move || {
        let destinations = destinations();
        let last = last_destination(&data_dir)
            .filter(|id| destinations.iter().any(|one| one.profile_id == *id));
        (destinations, last)
    })
    .await?;
    Ok(match heard {
        Ok(heard) => RecordingAudioSetupVm {
            available: true,
            sentence: None,
            system_audio: heard.computer,
            sources: heard.microphones,
            destinations,
            last_profile_id,
        },
        Err(sentence) => RecordingAudioSetupVm {
            available: false,
            sentence: Some(sentence),
            system_audio: false,
            sources: Vec::new(),
            destinations,
            last_profile_id,
        },
    })
}

/// Start an audio recording into one drive (its `recordings` folder), and remember the
/// drive when the person's choice is another one than keeper would have taken.
#[tauri::command]
pub async fn recording_audio_start(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    telemetry: State<'_, Arc<Telemetry>>,
    start: RecordingAudioStartVm,
) -> Result<RecordingStatusVm, IpcError> {
    let profile_id = start.profile_id.clone();
    let destination = ipc::off_async_runtime(move || drive_destination(&profile_id))
        .await?
        .ok_or_else(|| refused("That drive is not on this device now. Choose another one."))?;
    let session = SessionStart {
        target: Some(RecordingTargetVm::AudioOnly),
        system_audio: Some(start.system_audio),
        microphone_enabled: Some(true),
        microphone_device_id: start.source_id,
        camera_enabled: Some(false),
        camera_device_id: None,
        meta_title: start.title,
        meta_participants: None,
        meta_note: None,
        meta_tags: None,
        meta_custom: None,
        note: None,
        destination: Some(destination),
        audio_extension: "m4a",
        pause: None,
    };
    let status = begin(app, &state, telemetry.inner(), session).await?;
    remember_destination(&state, start.profile_id).await;
    Ok(status)
}

/// Pause the live recording: what was recorded is on disk before this answers.
#[tauri::command]
pub async fn recording_pause(state: State<'_, AppState>) -> Result<RecordingStatusVm, IpcError> {
    let control = live_control(&state)?;
    control.pause().await.map_err(sentence)?;
    ipc::recording_snapshot_off_runtime(&state).await
}

/// Go on with a paused recording, in the same session.
#[tauri::command]
pub async fn recording_resume(state: State<'_, AppState>) -> Result<RecordingStatusVm, IpcError> {
    let control = live_control(&state)?;
    control.resume().await.map_err(sentence)?;
    ipc::recording_snapshot_off_runtime(&state).await
}

/// The recorder's reason as a refusal. Its reasons carry no full stop, because a failure
/// notice and the tray line go on after them.
fn sentence(why: String) -> IpcError {
    refused(format!("{why}."))
}

/// The live session's pause, or the sentence that says why there is none.
fn live_control(state: &AppState) -> Result<PauseControl, IpcError> {
    ipc::live_pause_control(state)
        .ok_or_else(|| refused("Nothing is being recorded."))?
        .ok_or_else(|| refused("This recording cannot be paused on this device, only finished."))
}

/// What a recording can be made of on this machine.
struct Hearable {
    computer: bool,
    microphones: Vec<RecordingAudioSourceVm>,
}

#[cfg(target_os = "linux")]
async fn hearable(_state: &AppState) -> Result<Hearable, String> {
    use crate::recorder_linux::{Format, Pulse, SoundServer as _};
    let sound = ipc::off_async_runtime(|| {
        Format::here()?;
        Pulse.here()
    })
    .await
    .map_err(|error| error.message)??;
    Ok(Hearable {
        computer: sound.computer,
        microphones: sound
            .microphones
            .into_iter()
            .map(|one| RecordingAudioSourceVm {
                id: one.id,
                name: one.name,
                is_default: one.is_default,
            })
            .collect(),
    })
}

#[cfg(not(target_os = "linux"))]
async fn hearable(state: &AppState) -> Result<Hearable, String> {
    sidecar_hearable(state).await
}

/// The sidecar's microphones. Asked without asking the OS for anything: `listSources`
/// never prompts. Built on Linux too, so that a change of the port it calls is seen here
/// and not first on a Mac.
#[cfg_attr(target_os = "linux", allow(dead_code))]
async fn sidecar_hearable(state: &AppState) -> Result<Hearable, String> {
    use keeper_core::recording::Recorder as _;
    if !crate::macos_version::recording_supported() {
        return Err(NOT_HERE.to_owned());
    }
    let sources = state.recorder.list_sources().await.map_err(|error| {
        tracing::warn!(target: "keeper::recording", %error, "the microphones could not be listed");
        "keeper's recorder does not answer.".to_owned()
    })?;
    Ok(Hearable {
        computer: true,
        microphones: sources
            .microphones
            .into_iter()
            .map(|one| RecordingAudioSourceVm {
                id: one.id,
                name: one.name,
                // The sidecar does not say which one the system would take.
                is_default: false,
            })
            .collect(),
    })
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
const NOT_HERE: &str = "keeper records audio on Linux and on a Mac with macOS 13 or later.";

#[cfg(target_os = "linux")]
async fn begin(
    app: tauri::AppHandle,
    state: &AppState,
    telemetry: &Arc<Telemetry>,
    mut session: SessionStart,
) -> Result<RecordingStatusVm, IpcError> {
    use crate::recorder_linux::{Format, LinuxAudioRecorder, Pulse};
    let format = ipc::off_async_runtime(Format::here)
        .await?
        .map_err(refused)?;
    let (pause, requests) = PauseControl::new();
    session.audio_extension = format.extension();
    let recorder = Arc::new(LinuxAudioRecorder::new(
        Arc::new(Pulse),
        format,
        requests,
        pause.loudness(),
    ));
    session.pause = Some(pause);
    ipc::start_recording_session(app, state, telemetry, session, recorder)
}

#[cfg(not(target_os = "linux"))]
async fn begin(
    app: tauri::AppHandle,
    state: &AppState,
    telemetry: &Arc<Telemetry>,
    session: SessionStart,
) -> Result<RecordingStatusVm, IpcError> {
    sidecar_begin(app, state, telemetry, session).await
}

/// The sidecar's audio-only session. The person pressed Start, so this is where the OS
/// may ask for the microphone.
#[cfg_attr(target_os = "linux", allow(dead_code))]
async fn sidecar_begin(
    app: tauri::AppHandle,
    state: &AppState,
    telemetry: &Arc<Telemetry>,
    session: SessionStart,
) -> Result<RecordingStatusVm, IpcError> {
    use keeper_core::recording::Recorder as _;
    use keeper_core::vm::TccPermission;
    if !crate::macos_version::recording_supported() {
        return Err(ipc::to_ipc_error(CoreError::Unsupported(
            NOT_HERE.to_owned(),
        )));
    }
    let permission = state
        .recorder
        .request_microphone()
        .await
        .map_err(ipc::to_ipc_error)?;
    if permission != TccPermission::Granted {
        return Err(refused(
            "keeper may not use the microphone. Allow it in System Settings, Privacy & Security, \
             Microphone.",
        ));
    }
    ipc::start_recording_session(app, state, telemetry, session, Arc::clone(&state.recorder))
}

/// The drives whose recordings folder can be written now, in the order keeper lists them.
#[cfg(desktop)]
fn destinations() -> Vec<RecordingAudioDestinationVm> {
    crate::files_drives::held()
        .iter()
        .filter_map(|held| {
            let folder = held.roles.get(keeper_files_api::roles::RECORDINGS)?;
            let root = ipc::drive_destination(held)?.root;
            can_be_written(&root).then(|| RecordingAudioDestinationVm {
                profile_id: held.id(),
                domain: held.domain.clone(),
                drive: held.drive.clone(),
                name: held.drive.clone(),
                folder: folder.to_owned(),
            })
        })
        .collect()
}

/// The chosen drive's recordings folder, or `None` when this device holds it no more.
#[cfg(desktop)]
fn drive_destination(profile_id: &str) -> Option<RecordingDestination> {
    ipc::drive_destination(&crate::files_drives::by_id(profile_id)?)
}

/// A phone records nothing.
#[cfg(not(desktop))]
fn destinations() -> Vec<RecordingAudioDestinationVm> {
    Vec::new()
}

#[cfg(not(desktop))]
fn drive_destination(_profile_id: &str) -> Option<RecordingDestination> {
    None
}

/// Whether `folder`, or the nearest folder above it that exists, takes a new file. Asked
/// of the permissions and not with a probe file: this is read whenever the Recordings
/// place is looked at, and a drive's folder is watched. The start probes for real.
#[cfg_attr(not(desktop), allow(dead_code))]
fn can_be_written(folder: &Path) -> bool {
    let Some(here) = folder.ancestors().find(|one| one.is_dir()) else {
        return false;
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use rustix::fs::{access, Access};
        access(here, Access::WRITE_OK | Access::EXEC_OK).is_ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        std::fs::metadata(here).is_ok_and(|about| !about.permissions().readonly())
    }
}

/// The drive recorded into last by this process.
static LAST: Mutex<Option<String>> = Mutex::new(None);

fn last_destination(data_dir: &Path) -> Option<String> {
    let here = LAST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    here.or_else(|| {
        keeper_core::registry::get_recording_destination_profile(data_dir)
            .ok()
            .flatten()
    })
}

/// Keep the drive the person chose as the recordings destination, so that it is the one
/// offered next time. The session is running, so a setting that cannot be written costs
/// that and nothing else.
async fn remember_destination(state: &AppState, profile_id: String) {
    *LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(profile_id.clone());
    let platform = Arc::clone(&state.platform);
    let kept = ipc::off_async_runtime(move || {
        let data_dir = platform.data_dir()?;
        let effective = ipc::effective_destination_profile(&data_dir, &platform);
        keep_destination(&data_dir, effective.as_deref(), &profile_id)
    })
    .await
    .map(|kept| kept.map_err(ipc::to_ipc_error));
    match kept {
        // The archive follows every recordings root, and this one may be new to it.
        Ok(Ok(true)) => ipc::spawn_recordings_index_rebuild(
            state,
            ipc::RecordingsIndexTrigger::because("a recording was started into another drive"),
        ),
        Ok(Ok(false)) => {}
        Ok(Err(error)) | Err(error) => tracing::warn!(
            error = %error.message,
            "the drive recorded into could not be remembered"
        ),
    }
}

/// Write `chosen` into the destination setting when it says something new: not when it is
/// the drive keeper resolves to anyway (nobody chose that), and not over a plain folder
/// chosen in Settings, where a Mac's screen recordings go. Whether it was written.
fn keep_destination(
    data_dir: &Path,
    effective: Option<&str>,
    chosen: &str,
) -> Result<bool, CoreError> {
    if effective == Some(chosen)
        || keeper_core::registry::get_recording_destination_dir(data_dir)?.is_some()
    {
        return Ok(false);
    }
    keeper_core::registry::set_recording_destination_profile(data_dir, chosen)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(status: &Mutex<RecordingStatusVm>) -> Option<(bool, bool)> {
        let clock = ipc::status_lock(status).clock?;
        Some((clock.running_since_epoch_ms.is_some(), clock.can_pause))
    }

    #[test]
    fn the_snapshot_has_a_clock_from_the_first_sound_and_says_what_can_be_paused() {
        let status = Mutex::new(RecordingStatusVm::idle());
        let mut clock = SessionClock::new(true);
        clock.fold(&RecordingEvent::PreflightStarted, &status);
        assert_eq!(at(&status), None, "nothing runs while the devices open");
        clock.fold(&RecordingEvent::CaptureStarted, &status);
        assert_eq!(at(&status), Some((true, true)));
        clock.fold(&RecordingEvent::Paused, &status);
        assert_eq!(
            at(&status),
            Some((false, true)),
            "paused, and still pausable"
        );
        clock.fold(&RecordingEvent::Stopping, &status);
        assert_eq!(at(&status), Some((false, false)), "a stop cannot be paused");

        let mut mac = SessionClock::new(false);
        mac.fold(&RecordingEvent::CaptureStarted, &status);
        assert_eq!(at(&status), Some((true, false)));
    }

    #[test]
    fn the_level_tells_silence_from_speech_whatever_the_gain_and_only_while_it_records() {
        let (control, _requests) = PauseControl::new();
        let loudness = control.loudness();
        let level = |running: Option<u64>| {
            let mut clock = RecordingClockVm {
                recorded_ms: 0,
                running_since_epoch_ms: running,
                can_pause: true,
                level: Some(0.9),
            };
            control.read_level(&mut clock);
            clock.level
        };
        assert_eq!(level(Some(1)), None, "nothing was heard yet");
        let after = |heard: &[f64]| {
            heard.iter().for_each(|decibels| loudness.hear(*decibels));
            level(Some(1)).expect("a level")
        };
        // A good microphone in a quiet room, and somebody who speaks in it.
        assert_eq!(after(&[f64::NEG_INFINITY]), 0.0);
        assert_eq!(after(&[-55.0; 100]), 0.0);
        let speech = after(&[-26.0; 10]);
        assert!((0.45..0.6).contains(&speech), "{speech}");
        assert_eq!(after(&[0.0]), 1.0);
        // One turned up until it hisses: that is what silence is there.
        let hiss = after(&[-28.5; 400]);
        assert!(hiss < 0.06, "{hiss}");
        let speech = after(&[-12.0; 10]);
        assert!((0.5..0.7).contains(&speech), "{speech}");
        // Music that never pauses does not come to be read as silence.
        let music = after(&[-12.0; 1_000]);
        assert!(music > 0.5, "{music}");
        assert_eq!(level(None), None, "a paused recording is not loud");
        loudness.hush();
        assert_eq!(level(Some(1)), None);
    }

    #[tokio::test]
    async fn a_request_to_an_ended_session_is_a_sentence() {
        let (control, requests) = PauseControl::new();
        drop(requests);
        assert_eq!(
            control.pause().await,
            Err("This recording has ended".to_owned())
        );
        let (control, mut requests) = PauseControl::new();
        let (answer, ()) = tokio::join!(control.resume(), async {
            // The session ends with the request in its hands.
            drop(requests.recv().await);
        });
        assert_eq!(answer, Err("This recording has ended".to_owned()));
    }

    #[test]
    fn only_a_choice_is_kept_and_never_over_a_plain_folder() {
        let data = tempfile::tempdir().expect("data dir");
        let stored =
            || keeper_core::registry::get_recording_destination_profile(data.path()).expect("read");
        assert!(!keep_destination(data.path(), Some("files-a"), "files-a").expect("same"));
        assert_eq!(stored(), None, "keeper's own answer is nobody's choice");
        assert!(keep_destination(data.path(), Some("files-a"), "files-b").expect("another"));
        assert_eq!(stored().as_deref(), Some("files-b"));

        keeper_core::registry::set_recording_destination_dir(data.path(), "/movies").expect("dir");
        assert!(!keep_destination(data.path(), None, "files-c").expect("folder"));
        assert_eq!(stored().as_deref(), Some("files-b"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_that_takes_no_file_is_no_destination() {
        use std::os::unix::fs::PermissionsExt;
        let drive = tempfile::tempdir().expect("drive");
        let recordings = drive.path().join("40-media/recordings");
        assert!(can_be_written(&recordings), "the start makes the folder");
        std::fs::create_dir_all(&recordings).expect("folder");
        std::fs::set_permissions(&recordings, std::fs::Permissions::from_mode(0o500))
            .expect("read only");
        assert!(!can_be_written(&recordings));
        std::fs::set_permissions(&recordings, std::fs::Permissions::from_mode(0o700))
            .expect("restore");
    }
}
