//! Shell-side recording tests covering `RecordingRun`, `RecordingSink`,
//! recording note stubs, durability polling through `RecordingRun`, hotkeys,
//! device ULID minting, and recovery acknowledgement latching.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::DateTime;
use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_core::vm::{
    IpcErrorCode, NotifyTarget, RecordingDestinationKind, RecordingDurabilityState,
    RecordingDurabilityVm, RecordingStatusVm, RecordingUiState,
};
use keeper_notes::frontmatter::Frontmatter;
use keeper_recorder::destination::RecordingDestination;
use keeper_recorder::durability::{
    begin_recording_sync, durability_state, index_retitled_session_on, with_disk_figures,
    RecordingArchivePort, RecordingArchiveSession, RecordingDurabilityReader, RecordingSyncPort,
    RecordingSyncSession, SegmentDurability,
};
use keeper_recorder::error::{plain_lock, status_lock};
use keeper_recorder::session::scan_recovered_sessions;
use keeper_recorder::status::LiveFolderReservation;
use keeper_recorder::PauseControl;
use keeper_recordings::archive_recordings::recordings::{RecordingRow, RecordingSegmentRow};
use keeper_recordings::recording::{
    CaptureTarget, ManifestStatus, RecordingEvent, RecordingSession, SessionDevices,
    SessionManifest,
};
use keeper_telemetry::MicLossCause;

use super::super::recording::{
    acknowledge_recording_slot, claim_for_removal, dismiss_stub,
    latch_recovered_session_acknowledgement, live_snapshot, locate_stub, mint_session_id,
    recording_hotkey_conflict, recording_note_stub, recording_note_stub_dismiss,
    recording_note_stub_save, recording_session_summary, repoint_recording_slot_output, stop_run,
    stub_destination, stub_lookup, validate_recording_hotkey, write_recording_note_stub, Made,
    RecordingSink, StubDestination,
};
use super::super::state::{slot_lock, RecordingRun};
use crate::recording_audio::SessionClock;

struct CapturingPlatform {
    calls: Mutex<Vec<(String, String)>>,
}

impl CapturingPlatform {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl Platform for CapturingPlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("test".to_owned()))
    }
    fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
        Ok(None)
    }
    fn keychain_delete(&self, _key: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn open_url(&self, _url: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, title: &str, body: &str, _target: &NotifyTarget) -> Result<(), CoreError> {
        self.calls
            .lock()
            .expect("calls lock")
            .push((title.to_owned(), body.to_owned()));
        Ok(())
    }
    fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("test".to_owned()))
    }
    fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

fn resolution_platform() -> Arc<dyn Platform> {
    Arc::new(CapturingPlatform::new())
}

fn scan_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "keeper-rec-shell-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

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

fn reserved_set() -> Arc<Mutex<HashSet<PathBuf>>> {
    Arc::new(Mutex::new(HashSet::new()))
}

// --- recording hotkey commands (Story 20.4) -----------------------------
//
// The OS-registration legs of `recording_hotkey_set`/`_clear` need a live
// `AppHandle` + global-shortcut plugin (mirroring `hotkey_set`, which has the
// same seam); the command *decisions* — validation, persistence semantics,
// conflict detection, reveal-target resolution — are factored pure and
// covered here over temp dirs.

#[test]
fn recording_hotkey_registry_set_get_round_trip_and_clear_to_unset() {
    let dir = scan_temp_dir("rec-hotkey");
    // Absent ⇒ the unset default the commands report as `isDefault`.
    assert_eq!(
        keeper_core::registry::get_recording_hotkey(&dir).expect("get absent"),
        ""
    );
    // The set command's persistence leg: set → get round-trips.
    keeper_core::registry::set_recording_hotkey(&dir, "Control+Alt+R").expect("set");
    assert_eq!(
        keeper_core::registry::get_recording_hotkey(&dir).expect("get set"),
        "Control+Alt+R"
    );
    // The clear command's persistence leg: persist "" → unset again.
    keeper_core::registry::set_recording_hotkey(&dir, "").expect("clear");
    assert_eq!(
        keeper_core::registry::get_recording_hotkey(&dir).expect("get cleared"),
        ""
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_recording_accelerator_is_rejected_by_set_validation() {
    // Clearing is a separate command — an empty `set` must be rejected
    // before any registration is touched.
    assert!(validate_recording_hotkey("").is_err(), "empty is rejected");
    assert!(
        validate_recording_hotkey("Foo+").is_err(),
        "malformed is rejected"
    );
    assert!(
        validate_recording_hotkey("Control+Alt+R").is_ok(),
        "a valid chord passes validation"
    );
}

#[test]
fn recording_hotkey_conflict_surfaces_summon_clash_and_curated_shortcuts() {
    // A non-empty chord equal to the summon binding warns (the cross-check).
    assert_eq!(
        recording_hotkey_conflict("Control+Alt+Space", "Control+Alt+Space"),
        Some("Conflicts with the Summon keeper hotkey.".to_owned())
    );
    // The unset (empty) binding never claims a summon clash — even against
    // a hypothetically-empty summon value.
    assert_eq!(recording_hotkey_conflict("", ""), None);
    // A distinct chord is conflict-free.
    assert_eq!(
        recording_hotkey_conflict("Control+Alt+R", "Control+Alt+Space"),
        None
    );
    // A summon clash is caught case-insensitively (same binding to the OS).
    assert_eq!(
        recording_hotkey_conflict("control+alt+space", "Control+Alt+Space"),
        Some("Conflicts with the Summon keeper hotkey.".to_owned())
    );
    // The curated system-shortcut list still applies (reused `known_conflict`):
    // Spotlight's on a Mac, the compositor's Super on Linux.
    let expected = if cfg!(target_os = "linux") {
        "Super"
    } else {
        "Spotlight"
    };
    assert!(
        recording_hotkey_conflict("Super+Space", "Control+Alt+Space")
            .is_some_and(|warning| warning.contains(expected)),
        "curated system-shortcut warning surfaces"
    );
}

/// [`write_session`] plus Story 40.3's immutable identity in the manifest.
fn write_session_with_id(
    base: &Path,
    name: &str,
    session_id: &str,
    status: ManifestStatus,
) -> PathBuf {
    let folder = base.join(name);
    let mut manifest = SessionManifest::create_with_meta(
        folder.clone(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(keeper_recordings::recording::SessionMeta {
            session_id: Some(session_id.to_owned()),
            ..Default::default()
        }),
        None,
    )
    .expect("create session folder + manifest");
    std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 100]).expect("segment");
    manifest.reconcile_from_dir().expect("reconcile");
    manifest.status = status;
    manifest.write().expect("write manifest");
    folder
}

/// A destination root plus its own `keeper.db` data dir, for the
/// acknowledge round-trips (the latch reads the destination back out of the
/// registry, so the two have to agree).
fn ack_temp_dirs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = scan_temp_dir(tag);
    let base = root.join("dest");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&base).expect("destination root");
    keeper_core::registry::set_recording_destination_dir(&data_dir, &base.to_string_lossy())
        .expect("persist the destination");
    (root, base, data_dir)
}

#[test]
fn acknowledge_latches_the_session_id_and_survives_a_moved_folder() {
    let (root, base, data_dir) = ack_temp_dirs("ack-id");
    let year = base.join("2026");
    std::fs::create_dir_all(&year).expect("year dir");
    let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM0000000000000000000A";
    let folder =
        write_session_with_id(&year, "keeper-rec x", session_id, ManifestStatus::Recovered);
    assert_eq!(scan_recovered_sessions(&base, &[]).len(), 1);

    latch_recovered_session_acknowledgement(&data_dir, &resolution_platform(), &folder)
        .expect("latch the dismissal");
    let acknowledged = keeper_core::registry::get_recovered_sessions_acknowledged(&data_dir)
        .expect("read the seen-set back");
    assert_eq!(
        acknowledged,
        vec![session_id.to_owned()],
        "the identity is latched, not the path the session happens to live at"
    );
    assert!(scan_recovered_sessions(&base, &acknowledged).is_empty());

    // Story 40.4 retitles a session by MOVING its folder, and a user can
    // drag one into another year today. A path-keyed dismissal would be
    // orphaned by either and the card would come back unexplained.
    let new_year = base.join("2027");
    std::fs::create_dir_all(&new_year).expect("new year dir");
    std::fs::rename(&folder, new_year.join("keeper-rec renamed")).expect("move the session");

    assert!(
        scan_recovered_sessions(&base, &acknowledged).is_empty(),
        "a dismissal keyed on the session id survives the folder moving"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn acknowledge_falls_back_to_the_relative_path_without_a_session_id() {
    // A session recorded before Story 40.3 has no identity to key on, so
    // the root-relative path stays the key — and still round-trips.
    let (root, base, data_dir) = ack_temp_dirs("ack-legacy");
    let year = base.join("2026");
    std::fs::create_dir_all(&year).expect("year dir");
    let folder = write_session(&year, "keeper-rec legacy", ManifestStatus::Recovered);
    let other = write_session(&base, "keeper-rec other", ManifestStatus::Recovered);
    assert_eq!(scan_recovered_sessions(&base, &[]).len(), 2);

    latch_recovered_session_acknowledgement(&data_dir, &resolution_platform(), &folder)
        .expect("latch the dismissal");
    let acknowledged = keeper_core::registry::get_recovered_sessions_acknowledged(&data_dir)
        .expect("read the seen-set back");
    assert_eq!(acknowledged, vec!["2026/keeper-rec legacy".to_owned()]);

    let after = scan_recovered_sessions(&base, &acknowledged);
    assert_eq!(
        after.len(),
        1,
        "only the acknowledged session is suppressed"
    );
    assert_eq!(
        after[0].session_folder,
        other.to_string_lossy().into_owned()
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn acknowledge_survives_an_unreadable_destination_setting() {
    // The frontend drops the card from local state the moment it calls the
    // command, so a rejected dismiss shows as a success and then resurrects
    // the card later with no explanation. A data dir that is a FILE makes
    // every `keeper.db` read fail — and since Story 41.2 the destination read
    // degrades to the default root rather than erroring, so the latch is
    // skipped one step later (the folder is not under that root) and the
    // dismiss still succeeds. Either way it must never fail on the user.
    let root = scan_temp_dir("ack-no-db");
    let folder = write_session(&root, "keeper-rec x", ManifestStatus::Recovered);
    let data_dir = root.join("not-a-data-dir");
    std::fs::write(&data_dir, b"").expect("occupy the data-dir path with a file");

    assert!(
        latch_recovered_session_acknowledgement(&data_dir, &resolution_platform(), &folder).is_ok(),
        "an unreadable destination setting is a logged no-op, never a failed dismiss"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn session_summary_reports_manifest_authoritative_figures() {
    let base = scan_temp_dir("summary");
    let folder = write_session(&base, "keeper-rec summary", ManifestStatus::Finalized);
    let summary = recording_session_summary(folder.to_string_lossy().into_owned())
        .await
        .expect("summary");
    assert!(summary.session_folder.ends_with("keeper-rec summary"));
    assert_eq!(summary.screen_segment_count, 1);
    assert_eq!(summary.total_bytes, 100);
    let _ = std::fs::remove_dir_all(&base);
}

/// A test-only run slot in the given state (no stop trigger, no driver —
/// exactly what a settled/synthetic session holds).
fn run_slot_in(state: RecordingUiState, error: Option<&str>) -> Mutex<Option<RecordingRun>> {
    let mut snapshot = RecordingStatusVm::idle();
    snapshot.state = state;
    snapshot.error = error.map(str::to_owned);
    Mutex::new(Some(RecordingRun {
        session_id: "a-session".to_owned(),
        stop_tx: None,
        status: Arc::new(Mutex::new(snapshot)),
        driver: crate::ipc::state::Driver::over(),
        segment_cap_mb: 500,
        destination_dir: PathBuf::from("/tmp/keeper-ipc-test"),
        // A settled/synthetic session with no destination profile behind it:
        // `local`, and no engine is ever asked (Story 41.6).
        durability: None,
        pause: None,
        quiet: keeper_recorder::QuietAlarm::default(),
        writers: None,
        clock: SessionClock::default(),
    }))
}

/// A session says how it ended before its manifest and its note are written. Until its
/// driver has ended the slot is its own: no dismiss and no other start takes from a quit
/// what it has to wait for.
#[tokio::test]
async fn a_session_that_is_being_put_away_keeps_its_slot() {
    let slot = run_slot_in(RecordingUiState::Finalized, None);
    let (writes, written) = tokio::sync::oneshot::channel::<()>();
    let driver = crate::ipc::state::Driver::spawn(async move {
        let _ = written.await;
    });
    slot_lock(&slot).as_mut().expect("a run").driver = driver.clone();
    assert!(!acknowledge_recording_slot(&slot), "still being saved");
    let refused = crate::ipc::recording::refuse_a_second_session(slot_lock(&slot).as_ref())
        .expect_err("not yet");
    assert!(refused.message.contains("still being saved"), "{refused:?}");
    assert!(refused.retriable);

    writes.send(()).expect("the manifest is written");
    driver.ended().await;
    crate::ipc::recording::refuse_a_second_session(slot_lock(&slot).as_ref())
        .expect("the next one may start");
    assert!(acknowledge_recording_slot(&slot));
    assert!(slot_lock(&slot).is_none());
    crate::ipc::recording::refuse_a_second_session(None).expect("nothing recorded");
}

/// `keeper-cli app safe-to-close`: a recording is under way until its manifest, its note and
/// its files are written, and a slot that a start holds is waited for by nobody.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn safe_to_close_sees_a_recording_until_all_of_it_is_written() {
    use crate::ipc::recording_under_way;
    assert_eq!(recording_under_way(&Mutex::new(None)), Some(false));
    let slot = run_slot_in(RecordingUiState::Recording, None);
    assert_eq!(recording_under_way(&slot), Some(true));

    // It says that it is over; its driver writes the rest.
    let slot = run_slot_in(RecordingUiState::Finalized, None);
    assert_eq!(recording_under_way(&slot), Some(false));
    let (writes, written) = tokio::sync::oneshot::channel::<()>();
    let driver = crate::ipc::state::Driver::spawn(async move {
        let _ = written.await;
    });
    slot_lock(&slot).as_mut().expect("a run").driver = driver.clone();
    assert_eq!(recording_under_way(&slot), Some(true));
    writes.send(()).expect("the manifest is written");
    driver.ended().await;
    assert_eq!(recording_under_way(&slot), Some(false));

    // A thread of the recorder outlives the driver.
    let writers = keeper_recorder::writers::Writers::default();
    slot_lock(&slot).as_mut().expect("a run").writers = Some(writers.clone());
    let writer = writers.begins();
    assert_eq!(recording_under_way(&slot), Some(true));
    drop(writer);
    assert_eq!(recording_under_way(&slot), Some(false));

    let starting = slot_lock(&slot);
    let before = std::time::Instant::now();
    assert_eq!(recording_under_way(&slot), None);
    assert!(before.elapsed() < std::time::Duration::from_secs(1));
    drop(starting);
}

/// A driver that hangs is ended, and that is an end like any other.
#[tokio::test]
async fn a_driver_that_is_aborted_has_ended() {
    let driver = crate::ipc::state::Driver::spawn(std::future::pending());
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(!driver.has_ended());
    driver.abort();
    tokio::time::timeout(std::time::Duration::from_secs(5), driver.ended())
        .await
        .expect("ended");
    assert!(driver.has_ended());
}

/// The level is of the moment the snapshot is read: the kept one never holds it, and a
/// session recorded elsewhere has none.
#[test]
fn a_snapshot_is_read_with_how_loud_it_is_now() {
    let slot = run_slot_in(RecordingUiState::Recording, None);
    let level = || live_snapshot(&slot).expect("a session").0.clock?.level;
    let (control, _requests) = PauseControl::new();
    {
        let mut guard = slot_lock(&slot);
        let run = guard.as_mut().expect("a run");
        status_lock(&run.status).clock = Some(keeper_core::vm::RecordingClockVm {
            recorded_ms: 0,
            running_since_epoch_ms: Some(1),
            can_pause: true,
            level: None,
        });
    }
    control.loudness().hear(-15.0);
    assert_eq!(level(), None, "a sidecar's session does not say");
    slot_lock(&slot).as_mut().expect("a run").pause = Some(control.clone());
    assert_eq!(level(), Some(0.5));
    control.loudness().hear(0.0);
    assert!(level() > Some(0.9));
    let guard = slot_lock(&slot);
    let kept = status_lock(&guard.as_ref().expect("a run").status).clock;
    assert_eq!(kept.expect("a clock").level, None);
}

/// Story 18.4: acknowledging a terminal (failed) session clears the slot —
/// the next snapshot read is the honest idle default (error/warning gone),
/// which is what releases the held tray/banner error surfaces.
#[test]
fn acknowledge_clears_a_terminal_slot() {
    for state in [
        RecordingUiState::Failed,
        RecordingUiState::Finalized,
        RecordingUiState::Recovered,
    ] {
        let slot = run_slot_in(state, Some("keeper-rec exited unexpectedly"));
        assert!(acknowledge_recording_slot(&slot), "{state:?}");
        assert!(slot_lock(&slot).is_none(), "{state:?} slot cleared");
    }
}

/// Story 18.4: acknowledging a LIVE session is a strict no-op — the slot,
/// its state, and its snapshot are untouched (never a silent stop).
#[test]
fn acknowledge_is_a_noop_on_a_live_slot() {
    for state in [
        RecordingUiState::Preflight,
        RecordingUiState::Recording,
        RecordingUiState::Rotating,
        RecordingUiState::Stopping,
    ] {
        let slot = run_slot_in(state, None);
        assert!(!acknowledge_recording_slot(&slot), "{state:?}");
        let guard = slot_lock(&slot);
        let run = guard.as_ref().expect("slot retained");
        assert_eq!(status_lock(&run.status).state, state, "state untouched");
    }
}

/// Story 22.7: only a live session locks the switch. A settled slot
/// (finalized/failed/recovered) and no slot at all both allow the change —
/// the liveness snapshot `recording_settings_set` takes is exactly
/// `live_snapshot` + `is_live`.
#[test]
fn only_a_live_session_locks_echo_cancellation() {
    for state in [
        RecordingUiState::Preflight,
        RecordingUiState::Recording,
        RecordingUiState::Rotating,
        RecordingUiState::Stopping,
    ] {
        let slot = run_slot_in(state, None);
        assert!(
            live_snapshot(&slot).is_some_and(|(s, ..)| s.state.is_live()),
            "{state:?} must lock the switch"
        );
    }
    for state in [
        RecordingUiState::Finalized,
        RecordingUiState::Recovered,
        RecordingUiState::Failed,
    ] {
        let slot = run_slot_in(state, None);
        assert!(
            !live_snapshot(&slot).is_some_and(|(s, ..)| s.state.is_live()),
            "{state:?} must NOT lock the switch"
        );
    }
    let empty: Mutex<Option<RecordingRun>> = Mutex::new(None);
    assert!(!live_snapshot(&empty).is_some_and(|(s, ..)| s.state.is_live()));
}

/// Acknowledge with no session at all is a quiet no-op (idempotent dismiss).
#[test]
fn acknowledge_with_empty_slot_is_a_noop() {
    let slot: Mutex<Option<RecordingRun>> = Mutex::new(None);
    assert!(!acknowledge_recording_slot(&slot));
    assert!(slot_lock(&slot).is_none());
}

/// Story 34.3 (AD-34-5): the snapshot read is split so its `read_dir`/`stat`
/// half can leave the calling thread — the main thread on a non-`async`
/// command, which on macOS is also where `startDragging` resolves. The halves
/// must still compose into exactly the one authoritative read both the tray and
/// the command render from, so this pins what each half is responsible for.
#[test]
fn the_snapshot_halves_compose_into_one_authoritative_read() {
    // No session this app lifetime: the lock-held half reports nothing, which
    // is what makes both snapshot paths answer the honest idle default.
    let empty: Mutex<Option<RecordingRun>> = Mutex::new(None);
    assert!(live_snapshot(&empty).is_none());

    let slot = run_slot_in(RecordingUiState::Recording, None);
    let (live, segment_cap_mb, durability) =
        live_snapshot(&slot).expect("a live slot yields its snapshot");
    assert!(
        durability.is_none(),
        "a run with no destination profile carries no durability reader"
    );
    assert_eq!(live.state, RecordingUiState::Recording);
    // The cap is SESSION-captured on the run, not on the driver's snapshot, so
    // it has to travel out of the lock alongside it or the meter loses its
    // denominator once the read happens on another thread.
    assert_eq!(segment_cap_mb, 500);
    assert_eq!(
        live.segment_cap_mb, 0,
        "the stored snapshot never carries it"
    );

    // What came out is a clone: the blocking half owns it outright, so a driver
    // write landing meanwhile cannot mutate the value in flight.
    {
        let guard = slot_lock(&slot);
        let run = guard.as_ref().expect("slot retained");
        status_lock(&run.status).state = RecordingUiState::Stopping;
    }
    assert_eq!(live.state, RecordingUiState::Recording);

    // The disk half stamps the cap and reads the real byte figures.
    let folder = scan_temp_dir("snapshot-halves");
    std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 40]).expect("segment");
    let mut recording = live.clone();
    recording.output_path = Some(folder.to_string_lossy().into_owned());
    let enriched = with_disk_figures(recording, segment_cap_mb, None);
    assert_eq!(enriched.segment_cap_mb, 500);
    assert_eq!(enriched.on_disk_bytes, 40);
    assert_eq!(enriched.current_segment_bytes, 40);

    // A session whose folder is gone still yields a snapshot with the cap and
    // zeroed bytes — best-effort, never an error (Story 18.3).
    let _ = std::fs::remove_dir_all(&folder);
    let mut vanished = live.clone();
    vanished.output_path = Some(folder.to_string_lossy().into_owned());
    let enriched = with_disk_figures(vanished, segment_cap_mb, None);
    assert_eq!(enriched.segment_cap_mb, 500);
    assert_eq!(enriched.on_disk_bytes, 0);
    assert_eq!(enriched.current_segment_bytes, 0);
}

#[cfg(desktop)]
#[test]
fn the_session_id_is_device_scoped_and_never_repeats() {
    let data_dir = scan_temp_dir("start-identity");
    let first = mint_session_id(&data_dir).expect("mint a session id");
    let second = mint_session_id(&data_dir).expect("mint another session id");
    let (first_device, first_session) = first
        .split_once('-')
        .expect("the id splits into device and session");
    let (second_device, second_session) = second
        .split_once('-')
        .expect("the id splits into device and session");
    assert_eq!(
        first_device, second_device,
        "the device half is this machine's identity and does not move"
    );
    assert_ne!(
        first_session, second_session,
        "each session gets its own ULID"
    );
    assert_eq!(first_device.len(), 26, "a ULID is 26 Crockford characters");
    assert_eq!(first_session.len(), 26);
    assert!(
        first.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
        "the id is used in a markdown link and a shell word: {first}"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// which may be a symlinked one — and the removal is refused until the
/// recorder lets it go.
#[cfg(desktop)]
#[test]
fn a_live_sessions_folder_is_not_claimed_for_removal() {
    let base = std::env::temp_dir().join(format!(
        "keeper-removal-claim-{}-{}",
        std::process::id(),
        ulid::Ulid::new()
    ));
    let folder = base.join("recordings/2026/standup");
    std::fs::create_dir_all(&folder).expect("session folder");
    let folder = folder.canonicalize().expect("canonical");
    let reserved = reserved_set();

    let recording = LiveFolderReservation::reserve(&reserved, folder.clone());
    let refused = claim_for_removal(&reserved, &folder, "S1").expect_err("live");
    assert_eq!(refused.code, IpcErrorCode::RecordingSessionLive);
    assert!(
        plain_lock(&reserved).contains(&folder),
        "the refusal must not release the recorder's claim"
    );
    drop(recording);

    #[cfg(unix)]
    {
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&folder, &alias).expect("symlink");
        let recording = LiveFolderReservation::reserve(&reserved, alias);
        assert!(
            claim_for_removal(&reserved, &folder, "S1").is_err(),
            "the same folder under another spelling is still the live one"
        );
        drop(recording);
    }

    let claim = claim_for_removal(&reserved, &folder, "S1").expect("finished, so removable");
    assert!(
        plain_lock(&reserved).contains(&folder),
        "held while it is deleted"
    );
    drop(claim);
    assert!(plain_lock(&reserved).is_empty());
    let _ = std::fs::remove_dir_all(&base);
}

/// Story 40.4: the kept status snapshot is what the frontend re-adopts on
/// every remount, so a retitle that leaves it naming the old folder hands the
/// card a path that no longer exists.
#[cfg(desktop)]
#[test]
fn a_retitle_repoints_the_kept_status_snapshot_only_on_an_exact_match() {
    let slot = run_slot_in(RecordingUiState::Finalized, None);
    let source = PathBuf::from("/tmp/keeper-rec/2026-08-05 1432");
    let destination = PathBuf::from("/tmp/keeper-rec/2026-08-05 1432 standup");
    status_lock(&slot_lock(&slot).as_ref().expect("the slot").status.clone()).output_path =
        Some(source.to_string_lossy().into_owned());

    // A slot describing a DIFFERENT session is none of this retitle's
    // business, even though it is in the same root.
    assert!(!repoint_recording_slot_output(
        &slot,
        Path::new("/tmp/keeper-rec/2026-08-05 1500"),
        &destination
    ));
    assert!(repoint_recording_slot_output(&slot, &source, &destination));
    let snapshot = live_snapshot(&slot).expect("the slot").0;
    assert_eq!(
        snapshot.output_path.as_deref(),
        Some(destination.to_string_lossy().as_ref()),
        "the snapshot still names the folder the session moved out of"
    );

    // An empty slot has nothing to follow, and says so rather than panicking.
    let empty: Mutex<Option<RecordingRun>> = Mutex::new(None);
    assert!(!repoint_recording_slot_output(
        &empty,
        &source,
        &destination
    ));
}

// --- Story 41.5: committed at close, pushed on policy -------------------

/// One call a session made on the engine seam, kept in the order it was made
/// so a test can assert both the COUNT and what came last.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SyncCall {
    EnsureLfsRule(String),
    NoteFinished(PathBuf),
    Push,
    /// Story 41.6: the status poll asking about a path. Recorded like every
    /// other call so "a plain folder asks the engine nothing" stays one
    /// assertion over one vector.
    Durability(PathBuf),
}

/// A counting [`RecordingSyncPort`] double — the test seam this story needs.
///
/// The whole acceptance criteria is stated in counts (48 commits, ONE
/// `.gitattributes` write, ONE `manifest.json` write, one push), and every one
/// of them is a call the sink either makes or does not. A real `Engine` would
/// answer the same questions with a git repository, a `sync.db` and a remote
/// attached; this answers them with a vector.
///
/// Story 41.6 adds a SCRIPT: the durability answers a session's polls get, in
/// order. That is what turns the story's I/O matrix into ordinary unit tests —
/// a protected-branch rejection, a network killed mid-session and a transient
/// read failure are all just the next row of a `Vec`, and none of them needs a
/// remote to refuse anything.
struct CountingSyncPort {
    /// An engine that says no to everything: the LFS rule cannot be written
    /// and every assertion is dropped. The recorder must not be able to tell.
    refuses: bool,
    calls: Mutex<Vec<SyncCall>>,
    /// The scripted durability answers, one consumed per ask. The LAST row
    /// repeats forever, because a script describes the CHANGES and a ~1 Hz
    /// poll keeps asking long after the last one.
    durability: Mutex<Vec<Result<SegmentDurability, String>>>,
}

impl CountingSyncPort {
    fn new() -> Self {
        Self {
            refuses: false,
            calls: Mutex::new(Vec::new()),
            durability: Mutex::new(Vec::new()),
        }
    }

    /// A refusing engine reports the default policy, because that is what a
    /// profile it cannot read degrades to.
    fn refusing() -> Self {
        Self {
            refuses: true,
            calls: Mutex::new(Vec::new()),
            durability: Mutex::new(Vec::new()),
        }
    }

    /// A port whose durability answers are these, in order.
    fn scripted(answers: Vec<Result<SegmentDurability, String>>) -> Self {
        Self {
            refuses: false,
            calls: Mutex::new(Vec::new()),
            durability: Mutex::new(answers),
        }
    }

    fn record(&self, call: SyncCall) {
        self.calls.lock().expect("lock sync calls").push(call);
    }

    fn calls(&self) -> Vec<SyncCall> {
        self.calls.lock().expect("lock sync calls").clone()
    }

    fn count(&self, want: &SyncCall) -> usize {
        self.calls().iter().filter(|call| *call == want).count()
    }

    fn assertions(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| matches!(call, SyncCall::NoteFinished(_)))
            .count()
    }

    fn pushes(&self) -> usize {
        self.count(&SyncCall::Push)
    }

    /// How many times the status poll asked about durability.
    fn durability_asks(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| matches!(call, SyncCall::Durability(_)))
            .count()
    }
}

impl RecordingSyncPort for CountingSyncPort {
    fn ensure_lfs_rule(&self, _profile_id: &str, extension: &str) -> Result<bool, String> {
        self.record(SyncCall::EnsureLfsRule(extension.to_owned()));
        if self.refuses {
            Err("this profile has no working tree".to_owned())
        } else {
            Ok(true)
        }
    }

    fn note_finished(&self, _profile_id: &str, path: &Path) -> bool {
        self.record(SyncCall::NoteFinished(path.to_path_buf()));
        !self.refuses
    }

    fn request_push(&self, _profile_id: &str) {
        self.record(SyncCall::Push);
    }

    fn path_durability(&self, _profile_id: &str, path: &Path) -> Result<SegmentDurability, String> {
        self.record(SyncCall::Durability(path.to_path_buf()));
        let mut script = self.durability.lock().expect("lock durability script");
        if script.len() > 1 {
            script.remove(0)
        } else {
            // An empty script is an engine that knows nothing yet — which is
            // the honest answer before the first commit, and what every
            // Story 41.5 test (which never polls) would get.
            script
                .first()
                .cloned()
                .unwrap_or_else(|| Ok(SegmentDurability::default()))
        }
    }
}

/// A destination that resolved to a recordings-flagged profile whose
/// recordings root is `root`.
///
/// `volume: None` is the Story 41.7 answer for "a synced folder on a disk
/// that is always there": removability IS the `Option`, so a fixture that
/// says `None` is asserting the non-removable case rather than leaving a
/// field unset. The removable cases build their own destinations.
fn profile_destination(root: &Path) -> RecordingDestination {
    RecordingDestination {
        root: root.to_path_buf(),
        kind: RecordingDestinationKind::Profile,
        profile_id: Some("profile-1".to_owned()),
        profile_name: Some("tgdrive".to_owned()),
        missed: None,
    }
}

/// A plain-folder destination — the same root, no profile behind it, and so
/// no volume to be attached or not (Story 41.7).
fn folder_destination(root: &Path) -> RecordingDestination {
    RecordingDestination {
        root: root.to_path_buf(),
        kind: RecordingDestinationKind::Folder,
        profile_id: None,
        profile_name: None,
        missed: None,
    }
}

/// A sink over a real session folder, with the manifest its start wrote
/// (`create_with_meta`): the sink writes it once more, at finalize.
fn recording_sink_in(folder: &Path, sync: Option<RecordingSyncSession>) -> RecordingSink {
    recording_sink_indexed(folder, sync, None)
}

/// [`recording_sink_in`], plus the Story 42.1 archive half a session carries
/// when the app has an `archive.db` open.
///
/// The manifest is created WITH metadata here (unlike the 41.5 path it
/// replaced) because a completion row is supposed to carry the session's
/// title, participants, note, tags and custom fields — a sink over a
/// meta-less manifest could only ever prove that nulls arrive.
fn recording_sink_indexed(
    folder: &Path,
    sync: Option<RecordingSyncSession>,
    archive: Option<Arc<RecordingArchiveSession>>,
) -> RecordingSink {
    let manifest = SessionManifest::create_with_meta(
        folder.to_path_buf(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(indexed_meta()),
        Some(INDEXED_STARTED_AT.to_owned()),
    )
    .expect("create session folder + manifest");
    RecordingSink {
        machine: RecordingSession::new(),
        manifest,
        status: Arc::new(Mutex::new(RecordingStatusVm::idle())),
        platform: Arc::new(CapturingPlatform::new()),
        sync,
        archive,
        mic_lost: Box::new(|_: MicLossCause| {}),
        mic_lost_reported: [false; 3],
        silent: keeper_recorder::silence::SilentTime::default(),
        clock: SessionClock::default(),
        writers: None,
        lock: None,
    }
}

/// A session whose recorder left something that may still write: nothing of its end is
/// written down, also once that writer is gone, and the next start finds it as a crash
/// would have left it.
#[test]
fn a_session_with_a_writer_left_is_not_finished_here() {
    let base = std::env::temp_dir().join(format!("keeper-left-{}", ulid::Ulid::new()));
    let writers = keeper_recorder::writers::Writers::default();
    for (what, finished) in [("through", true), ("still writes", false), ("left", false)] {
        let folder = base.join(what);
        let mut sink = recording_sink_in(&folder, None);
        let writers = match what {
            "through" => writers.clone(),
            _ => Default::default(),
        };
        let writer = writers.begins();
        sink.writers = Some(writers.clone());
        match what {
            "still writes" => writer.never_ended(),
            "left" => {
                writers.leave();
                drop(writer);
            }
            _ => drop(writer),
        }
        drive_synthetic_session(&mut sink, 1);
        let manifest = SessionManifest::load(&folder).expect("a manifest");
        assert_eq!(
            manifest.status != ManifestStatus::Recording,
            finished,
            "{what}"
        );
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// Close one segment the way a rotation does: the sidecar renames the file
/// onto its final name (Story 41.3) and only then reports it.
fn close_segment(sink: &mut RecordingSink, index: u32) {
    let path = sink
        .manifest
        .folder()
        .join(format!("screen-{index:04}.mov"));
    std::fs::write(&path, vec![7u8; 64]).expect("segment file");
    sink.handle(RecordingEvent::SegmentClosed {
        index,
        path: Some(path.to_string_lossy().into_owned()),
        bytes: Some(64),
        track: Some("screen".to_owned()),
        pts_start: Some(f64::from(index)),
        pts_end: Some(f64::from(index) + 1.0),
    });
}

/// A four-hour session, synthetically: preflight, capture, `rotations` closed
/// segments, stop, finalize. 48 rotations is the AC's session; a real sidecar
/// would take four hours to say the same thing.
fn drive_synthetic_session(sink: &mut RecordingSink, rotations: u32) {
    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    for index in 0..rotations {
        close_segment(sink, index);
    }
    sink.handle(RecordingEvent::Stopping);
    sink.handle(RecordingEvent::Finalized);
}

/// A paused session is live for everything that asks (a quit warns, Stop is there)
/// and its clock stands; a pause that was no choice says so in its own words, and the
/// manifest it ends with is an ordinary finished one.
#[test]
fn a_paused_session_stays_live_and_its_clock_stands_still() {
    let folder = scan_temp_dir("rec-paused").join("session");
    let mut sink = recording_sink_in(&folder, None);
    let platform = Arc::new(CapturingPlatform::new());
    sink.platform = platform.clone();
    sink.clock = SessionClock::new(true);
    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    close_segment(&mut sink, 0);
    sink.handle(RecordingEvent::Paused);
    sink.handle(RecordingEvent::Warning {
        code: "micLost".to_owned(),
        message: "The microphone was disconnected, the recording is paused".to_owned(),
    });
    let paused = status_lock(&sink.status).clone();
    assert!(paused.state.is_live());
    let clock = paused.clock.expect("a clock");
    assert_eq!(clock.running_since_epoch_ms, None);
    assert_eq!(clock.recorded_ms, 1_000, "the segment's own second");
    assert!(clock.can_pause);
    let said = platform.calls();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].0, "Recording paused", "not \"still running\"");

    sink.handle(RecordingEvent::Stopping);
    sink.handle(RecordingEvent::Finalized);
    let done = status_lock(&sink.status).clone();
    assert_eq!(done.state, RecordingUiState::Finalized);
    let clock = done.clock.expect("what was recorded");
    assert_eq!((clock.recorded_ms, clock.can_pause), (1_000, false));
    assert_eq!(
        SessionManifest::load(&folder).expect("manifest").status,
        ManifestStatus::Finalized
    );
    let _ = std::fs::remove_dir_all(folder.parent().expect("temp"));
}

/// A USB microphone goes and recording goes on from the laptop's, which is said once;
/// later that one goes too, and the recording waits. Nobody asked for that, so it is
/// said whatever was said before, every time, and is over once it goes on.
#[test]
fn a_pause_nobody_asked_for_is_said_whatever_was_said_before() {
    let folder = scan_temp_dir("rec-paused-again").join("session");
    let mut sink = recording_sink_in(&folder, None);
    let platform = Arc::new(CapturingPlatform::new());
    sink.platform = platform.clone();
    sink.clock = SessionClock::new(true);
    let warn = |message: &str| RecordingEvent::Warning {
        code: "micLost".to_owned(),
        message: message.to_owned(),
    };
    let shown = |sink: &RecordingSink| status_lock(&sink.status).warning.clone();
    const PAUSED: &str = "The microphone was disconnected, the recording is paused";
    const ELSEWHERE: &str = "The microphone was disconnected, recording goes on from Laptop";
    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    close_segment(&mut sink, 0);
    sink.handle(RecordingEvent::Paused);
    sink.handle(RecordingEvent::CaptureStarted);
    sink.handle(warn(ELSEWHERE));
    for index in [1, 2] {
        close_segment(&mut sink, index);
        sink.handle(RecordingEvent::Paused);
        sink.handle(warn(PAUSED));
        assert_eq!(shown(&sink).as_deref(), Some(PAUSED));
        sink.handle(RecordingEvent::CaptureStarted);
        assert_eq!(shown(&sink), None, "it is not paused any more");
    }
    let said: Vec<String> = platform.calls().into_iter().map(|one| one.0).collect();
    assert_eq!(
        said,
        ["Recording warning", "Recording paused", "Recording paused"]
    );

    // What is wrong while it records stays said when it is paused and goes on.
    sink.handle(warn(ELSEWHERE));
    close_segment(&mut sink, 3);
    sink.handle(RecordingEvent::Paused);
    sink.handle(RecordingEvent::CaptureStarted);
    assert_eq!(shown(&sink).as_deref(), Some(ELSEWHERE));
    // And the disk guard's own warning is not the microphone's to clear.
    close_segment(&mut sink, 4);
    sink.handle(RecordingEvent::Paused);
    sink.handle(warn(PAUSED));
    status_lock(&sink.status).warning = Some("Low disk space".to_owned());
    sink.handle(RecordingEvent::CaptureStarted);
    assert_eq!(shown(&sink).as_deref(), Some("Low disk space"));
    let _ = std::fs::remove_dir_all(folder.parent().expect("temp"));
}

/// The AC's counters in one session (FR-137, FR-146): 48 rotations produce 48
/// ledger lines and 48 assertions, ONE `.gitattributes` write and ONE
/// `manifest.json` write — the metadata of a live session is not rewritten
/// under the recorder that is still filling the folder.
#[test]
fn a_forty_eight_rotation_session_writes_one_lfs_rule_one_manifest_and_asserts_every_segment() {
    let root = scan_temp_dir("rec-41-5-counts");
    let folder = root.join("keeper-rec session");
    let port = Arc::new(CountingSyncPort::new());
    let sync = begin_recording_sync(&profile_destination(&root), "mov", Some(port.clone()))
        .expect("a profile destination opens the sync seam");
    let mut sink = recording_sink_in(&folder, Some(sync));

    // The rule is written at START, before a single event is folded — the
    // working tree does not change under a running recorder.
    assert_eq!(port.count(&SyncCall::EnsureLfsRule("mov".to_owned())), 1);

    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    for index in 0..48 {
        close_segment(&mut sink, index);
    }

    assert_eq!(
        sink.manifest.segments.len(),
        48,
        "one ledger line per closed segment"
    );
    assert_eq!(
        port.assertions(),
        48,
        "one finished-path assertion per closed segment"
    );
    assert_eq!(
        port.count(&SyncCall::EnsureLfsRule("mov".to_owned())),
        1,
        "48 rotations must not touch `.gitattributes` again"
    );
    let live = SessionManifest::load(&folder).expect("the start's manifest");
    assert!(
        live.status == ManifestStatus::Recording && live.segments.is_empty(),
        "a live session rewrote its metadata mid-recording"
    );

    sink.handle(RecordingEvent::Stopping);
    sink.handle(RecordingEvent::Finalized);

    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert!(matches!(written.status, ManifestStatus::Finalized));
    assert_eq!(
        written.segments.len(),
        48,
        "the one write carries every segment"
    );
    assert_eq!(
        written.segments[7].pts_start,
        Some(7.0),
        "the terminal reconcile kept the host-clock bounds by index"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A sink whose microphone-loss reports land in the returned list.
fn mic_loss_sink(folder: &Path) -> (RecordingSink, Arc<Mutex<Vec<MicLossCause>>>) {
    let reported = Arc::new(Mutex::new(Vec::new()));
    let mut sink = recording_sink_in(folder, None);
    let into = Arc::clone(&reported);
    sink.mic_lost = Box::new(move |cause: MicLossCause| {
        into.lock().expect("reports").push(cause);
    });
    (sink, reported)
}

fn warning(code: &str) -> RecordingEvent {
    RecordingEvent::Warning {
        code: code.to_owned(),
        message: "microphone disconnected".to_owned(),
    }
}

/// The sidecar repeats a loss (a failed fallback re-sends `micLost`,
/// silence re-arms): each cause is reported once per session, in the
/// order the session first hit it.
#[test]
fn a_session_reports_each_microphone_loss_cause_once() {
    let root = scan_temp_dir("rec-mic-loss-once");
    let (mut sink, reported) = mic_loss_sink(&root.join("session"));
    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    for code in ["micLost", "micLost", "micStalled", "micSilent", "micSilent"] {
        sink.handle(warning(code));
    }
    assert_eq!(
        *reported.lock().expect("reports"),
        [
            MicLossCause::Removed,
            MicLossCause::Stalled,
            MicLossCause::Silent
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The finished recording says that nobody was heard: in its manifest, and so on its card,
/// long after the alarm is gone. One in which somebody was heard all along says nothing.
#[test]
fn a_finished_recording_says_how_long_the_microphone_was_silent() {
    let root = scan_temp_dir("rec-silent-time");
    for (name, warnings, said) in [("silent", 2, Some(41)), ("heard", 0, None)] {
        let folder = root.join(name);
        let (mut sink, _) = mic_loss_sink(&folder);
        sink.handle(RecordingEvent::PreflightStarted);
        sink.handle(RecordingEvent::CaptureStarted);
        for times in 0..warnings {
            sink.handle(RecordingEvent::SilentSoFar {
                seconds: f64::from(times) * 40.5,
            });
            sink.handle(warning("micSilent"));
        }
        sink.handle(RecordingEvent::WarningEnded {
            code: "micSilent".to_owned(),
            message: "it sends sound again".to_owned(),
        });
        sink.handle(RecordingEvent::Stopping);
        sink.handle(RecordingEvent::Finalized);
        let written = SessionManifest::load(&folder).expect("the finalized manifest");
        assert_eq!(written.status, ManifestStatus::Finalized);
        assert_eq!(written.microphone_silent_seconds, said);
        let summary = keeper_recorder::session::manifest_summary(&folder, &written);
        assert_eq!(summary.microphone_silent_seconds, said);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// "Record without microphone" reaches the snapshot and the recorder, and only while there is
/// something to know of.
#[tokio::test]
async fn a_person_who_knows_quiets_the_live_recording() {
    let slot = run_slot_in(RecordingUiState::Recording, None);
    let quiet = slot_lock(&slot).as_ref().expect("a run").quiet.clone();
    let asked = || {
        let quiet = quiet.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_millis(50), quiet.asked())
                .await
                .is_ok()
        }
    };
    crate::ipc::quiet_alarm(&slot);
    assert!(!asked().await, "nothing is silent");

    let status = Arc::clone(&slot_lock(&slot).as_ref().expect("a run").status);
    status_lock(&status).alarm = Some(keeper_core::vm::RecordingAlarmVm {
        kind: keeper_core::vm::RecordingAlarmKind::MicSilent,
        message: "it sends no sound".to_owned(),
        since_epoch_ms: 1,
        quiet: false,
    });
    crate::ipc::quiet_alarm(&slot);
    assert!(asked().await);
    assert!(status_lock(&status)
        .alarm
        .as_ref()
        .is_some_and(|alarm| alarm.quiet));
    crate::ipc::quiet_alarm(&Mutex::new(None));
}

/// Only a microphone warning the machine accepted counts: one before
/// capture started is rejected, and a camera loss is not a microphone's.
#[test]
fn a_rejected_or_unrelated_warning_reports_no_microphone_loss() {
    let root = scan_temp_dir("rec-mic-loss-none");
    let (mut sink, reported) = mic_loss_sink(&root.join("session"));
    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(warning("micLost"));
    sink.handle(RecordingEvent::CaptureStarted);
    sink.handle(warning("cameraLost"));
    assert!(reported.lock().expect("reports").is_empty());
    sink.handle(warning("micLost"));
    assert_eq!(*reported.lock().expect("reports"), [MicLossCause::Removed]);
    let _ = std::fs::remove_dir_all(&root);
}

/// The default policy publishes nothing during the meeting (FR-136, AD-70):
/// durability is immediate, publication waits for the session to end.
#[test]
fn the_default_session_end_policy_asks_for_no_push_until_the_session_ends() {
    let root = scan_temp_dir("rec-41-5-session-end");
    let folder = root.join("keeper-rec session");
    let port = Arc::new(CountingSyncPort::new());
    let sync = begin_recording_sync(&profile_destination(&root), "mov", Some(port.clone()))
        .expect("the sync seam");
    let mut sink = recording_sink_in(&folder, Some(sync));

    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    for index in 0..48 {
        close_segment(&mut sink, index);
    }
    assert_eq!(
        port.pushes(),
        0,
        "no push may be asked for while the recorder is running"
    );

    sink.handle(RecordingEvent::Stopping);
    sink.handle(RecordingEvent::Finalized);

    assert_eq!(
        port.pushes(),
        1,
        "exactly one push, and only once the session ended"
    );
    assert_eq!(
        port.calls().last(),
        Some(&SyncCall::Push),
        "the session's last word to the engine is its push"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A plain folder is not a synced folder, and the sink must not treat it like
/// one: no assertion, no push, no engine call at all — while the recording
/// itself is exactly as complete.
#[test]
fn a_plain_folder_destination_makes_no_engine_call_at_all() {
    let root = scan_temp_dir("rec-41-5-folder");
    let folder = root.join("keeper-rec session");
    let port = Arc::new(CountingSyncPort::new());
    assert!(
        begin_recording_sync(&folder_destination(&root), "mov", Some(port.clone())).is_none(),
        "there is no profile to open a seam onto"
    );

    let mut sink = recording_sink_in(&folder, None);
    drive_synthetic_session(&mut sink, 48);

    assert!(
        port.calls().is_empty(),
        "a plain folder asked the engine for something: {:?}",
        port.calls()
    );
    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert_eq!(
        written.segments.len(),
        48,
        "the ledger is the recorder's own"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The epic's posture in one test (NFR-34): an engine that refuses everything
/// — the LFS rule fails, every assertion is dropped — costs the recording
/// nothing. Not one ledger line, not the finalize, not the manifest.
#[test]
fn an_engine_that_refuses_everything_does_not_cost_a_single_ledger_line() {
    let root = scan_temp_dir("rec-41-5-refusing");
    let folder = root.join("keeper-rec session");
    let port = Arc::new(CountingSyncPort::refusing());
    let sync = begin_recording_sync(&profile_destination(&root), "mov", Some(port.clone()))
        .expect("the seam opens even against an engine that refuses everything");
    let mut sink = recording_sink_in(&folder, Some(sync));
    drive_synthetic_session(&mut sink, 48);

    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert_eq!(written.segments.len(), 48);
    assert!(matches!(written.status, ManifestStatus::Finalized));
    assert_eq!(
        status_lock(&sink.status).state,
        RecordingUiState::Finalized,
        "a refused sync must never surface as a failed session"
    );
    assert_eq!(
        port.count(&SyncCall::EnsureLfsRule("mov".to_owned())),
        1,
        "a refused rule is not retried per rotation"
    );
    assert_eq!(port.assertions(), 48, "every segment is still asserted");
    assert_eq!(
        port.pushes(),
        1,
        "the session still says it ended; the engine still decides what that costs"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's "assertion refused" row, answered before the engine has to: a
/// session folder outside the profile's recordings root asserts nothing, takes
/// the ordinary settle path, and records exactly as usual.
#[test]
fn a_session_outside_the_recordings_root_asserts_nothing_and_still_records() {
    let root = scan_temp_dir("rec-41-5-outside");
    let recordings_root = root.join("recordings");
    std::fs::create_dir_all(&recordings_root).expect("recordings root");
    let folder = root.join("elsewhere");
    let port = Arc::new(CountingSyncPort::new());
    let sync = begin_recording_sync(
        &profile_destination(&recordings_root),
        "mov",
        Some(port.clone()),
    )
    .expect("the sync seam");
    let mut sink = recording_sink_in(&folder, Some(sync));
    drive_synthetic_session(&mut sink, 3);

    assert_eq!(
        port.assertions(),
        0,
        "a path the engine would refuse is never asserted"
    );
    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert_eq!(written.segments.len(), 3, "the recording is unaffected");
    let _ = std::fs::remove_dir_all(&root);
}

// --- Story 41.6: durability you can read --------------------------------

/// One engine answer, spelled as the facts the engine actually holds.
fn facts(committed: bool, pushed: bool, verified: bool) -> Result<SegmentDurability, String> {
    Ok(SegmentDurability {
        committed,
        pushed,
        verified,
        problem: None,
    })
}

/// The engine's reading of a session whose commits exist and whose push the
/// remote refused — the protected-branch and killed-network rows.
fn refused(reason: &str) -> Result<SegmentDurability, String> {
    Ok(SegmentDurability {
        committed: true,
        pushed: false,
        verified: false,
        problem: Some(reason.to_owned()),
    })
}

/// A run slot exactly as `recording_start` leaves one for a PROFILE
/// destination: a live snapshot naming the session folder, plus the
/// durability reader over the scripted port.
fn durability_slot(folder: &Path, port: Arc<CountingSyncPort>) -> Mutex<Option<RecordingRun>> {
    durability_slot_indexed(folder, port, None)
}

/// [`durability_slot`], plus the Story 42.1 archive half the reader updates
/// when the floor climbs.
fn durability_slot_indexed(
    folder: &Path,
    port: Arc<CountingSyncPort>,
    archive: Option<Arc<RecordingArchiveSession>>,
) -> Mutex<Option<RecordingRun>> {
    let mut snapshot = RecordingStatusVm::idle();
    snapshot.state = RecordingUiState::Recording;
    snapshot.output_path = Some(folder.to_string_lossy().into_owned());
    Mutex::new(Some(RecordingRun {
        session_id: "a-session".to_owned(),
        stop_tx: None,
        status: Arc::new(Mutex::new(snapshot)),
        driver: crate::ipc::state::Driver::over(),
        segment_cap_mb: 500,
        destination_dir: folder.to_path_buf(),
        durability: Some(Arc::new(RecordingDurabilityReader::new(
            "profile-1".to_owned(),
            port,
            archive,
        ))),
        pause: None,
        quiet: keeper_recorder::QuietAlarm::default(),
        writers: None,
        clock: SessionClock::default(),
    }))
}

/// One turn of the ~1 Hz status poll, through the real two halves the
/// `recording_status` command runs — never the reader in isolation, so what
/// these tests assert is what the surface receives.
fn poll_durability(slot: &Mutex<Option<RecordingRun>>) -> RecordingDurabilityVm {
    let (snapshot, cap, reader) = live_snapshot(slot).expect("a live slot");
    with_disk_figures(snapshot, cap, reader.as_deref()).durability
}

/// The ranking, in one place: the strongest true fact wins. The last row is
/// the one that matters — a partially-updated set (pushed recorded before
/// committed) is optimistic by one rung rather than nonsense.
#[test]
fn durability_state_reads_the_strongest_true_fact() {
    use RecordingDurabilityState::*;
    let read = |c, p, v| {
        durability_state(&SegmentDurability {
            committed: c,
            pushed: p,
            verified: v,
            problem: None,
        })
    };
    assert_eq!(read(false, false, false), Local);
    assert_eq!(read(true, false, false), Committed);
    assert_eq!(read(true, true, false), Pushed);
    assert_eq!(read(true, true, true), Verified);
    assert_eq!(read(false, true, false), Pushed);
    assert_eq!(read(false, false, true), Verified);
    // The ordering the floor is a `max` over.
    assert!(Local < Committed && Committed < Pushed && Pushed < Verified);
}

/// The matrix's four advancing rows, in the order a real rotation produces
/// them: nothing committed yet ⇒ `local`; the segment is in a commit ⇒
/// `committed`; the commit is on the remote ⇒ `pushed`; the engine verified
/// the objects ⇒ `verified`. One ask per poll, and no problem ever named.
#[test]
fn a_profile_session_advances_local_committed_pushed_verified() {
    let folder = scan_temp_dir("rec-41-6-advance");
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(false, false, false),
        facts(true, false, false),
        facts(true, true, false),
        facts(true, true, true),
    ]));
    let slot = durability_slot(&folder, Arc::clone(&port));

    for expected in [
        RecordingDurabilityState::Local,
        RecordingDurabilityState::Committed,
        RecordingDurabilityState::Pushed,
        RecordingDurabilityState::Verified,
    ] {
        let reading = poll_durability(&slot);
        assert_eq!(reading.state, expected);
        assert_eq!(reading.detail, None, "{expected:?} named a problem");
    }
    assert_eq!(port.durability_asks(), 4, "one ask per poll, no more");
    assert_eq!(
        port.calls()
            .iter()
            .filter(|call| !matches!(call, SyncCall::Durability(_)))
            .count(),
        0,
        "reading durability must not commit, push or assert anything"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The question is asked about the SESSION FOLDER — taken from the snapshot,
/// so a retitle (Story 40.4) moves it with the session rather than leaving
/// the reader asking about a folder that no longer exists.
#[cfg(desktop)]
#[test]
fn the_durability_question_names_the_sessions_current_folder() {
    let folder = scan_temp_dir("rec-41-6-folder");
    let moved = folder.with_file_name("rec-41-6-folder standup");
    let port = Arc::new(CountingSyncPort::scripted(vec![facts(true, false, false)]));
    let slot = durability_slot(&folder, Arc::clone(&port));
    poll_durability(&slot);

    assert!(repoint_recording_slot_output(&slot, &folder, &moved));
    poll_durability(&slot);

    assert_eq!(
        port.calls(),
        vec![
            SyncCall::Durability(folder.clone()),
            SyncCall::Durability(moved),
        ]
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The matrix's plain-folder row, and its "engine unavailable (no git)" row
/// with it: both leave the run with no reader, both read `local`, and
/// neither asks the engine a single question — there is no profile, so there
/// is no further promise to make.
#[test]
fn a_plain_folder_session_reads_local_and_never_asks_the_engine() {
    let folder = scan_temp_dir("rec-41-6-plain");
    let port = Arc::new(CountingSyncPort::scripted(vec![facts(true, true, true)]));
    // What `recording_start` builds for a folder destination: no sync
    // session, therefore no reader.
    assert!(
        begin_recording_sync(&folder_destination(&folder), "mov", Some(port.clone())).is_none()
    );
    let mut snapshot = RecordingStatusVm::idle();
    snapshot.state = RecordingUiState::Recording;
    snapshot.output_path = Some(folder.to_string_lossy().into_owned());
    let slot = Mutex::new(Some(RecordingRun {
        session_id: "a-session".to_owned(),
        stop_tx: None,
        status: Arc::new(Mutex::new(snapshot)),
        driver: crate::ipc::state::Driver::over(),
        segment_cap_mb: 500,
        destination_dir: folder.clone(),
        durability: None,
        pause: None,
        quiet: keeper_recorder::QuietAlarm::default(),
        writers: None,
        clock: SessionClock::default(),
    }));

    for _ in 0..3 {
        assert_eq!(
            poll_durability(&slot),
            RecordingDurabilityVm::local(),
            "a plain folder is `local` and says so plainly"
        );
    }
    assert_eq!(
        port.durability_asks(),
        0,
        "a plain folder asked the engine about durability"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The matrix's mid-session-mix row, which is the whole reason the state is a
/// floor: segment 3 is pushed while segment 4 is still settling, and the
/// engine's answer for the folder drops back. The line must NOT walk
/// backwards — "would what I have recorded survive?" is a question about the
/// worst case of what is already captured, and that only ever improves.
#[test]
fn the_durability_floor_never_regresses_within_a_session() {
    let folder = scan_temp_dir("rec-41-6-floor");
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(true, true, false),
        facts(true, false, false),
        facts(false, false, false),
        facts(true, false, false),
    ]));
    let slot = durability_slot(&folder, Arc::clone(&port));

    assert_eq!(
        poll_durability(&slot).state,
        RecordingDurabilityState::Pushed
    );
    for _ in 0..3 {
        assert_eq!(
            poll_durability(&slot).state,
            RecordingDurabilityState::Pushed,
            "a later segment still settling walked the session backwards"
        );
    }

    // And it still CLIMBS: a floor is a `max`, not a latch on the first
    // answer.
    let climbing = Arc::new(CountingSyncPort::scripted(vec![facts(true, true, true)]));
    let slot = durability_slot(&folder, climbing);
    assert_eq!(
        poll_durability(&slot).state,
        RecordingDurabilityState::Verified
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The matrix's protected-branch and killed-network rows, which are the same
/// reading: the commits exist, the publication did not happen, and the
/// remote's own sentence is carried verbatim so no surface has to invent sync
/// language. The state stays `committed` — a refused push is not a failed
/// recording.
#[test]
fn a_refused_push_stays_committed_and_carries_the_reason_verbatim() {
    let folder = scan_temp_dir("rec-41-6-refused");
    let reason = "push rejected: protected branch main";
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(true, false, false),
        refused(reason),
    ]));
    let slot = durability_slot(&folder, port);

    assert_eq!(poll_durability(&slot).detail, None);
    let reading = poll_durability(&slot);
    assert_eq!(reading.state, RecordingDurabilityState::Committed);
    assert_eq!(
        reading.detail.as_deref(),
        Some(reason),
        "the reason must reach the surface unedited"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The reason does NOT floor. It names what is wrong NOW, so a push that
/// succeeds later clears it — a latched reason would outlive the problem it
/// describes and leave the banner warning about a resolved outage forever.
#[test]
fn a_reason_clears_once_publication_succeeds_while_the_state_holds() {
    let folder = scan_temp_dir("rec-41-6-reason-clears");
    let port = Arc::new(CountingSyncPort::scripted(vec![
        refused("push rejected: non-fast-forward"),
        facts(true, true, false),
    ]));
    let slot = durability_slot(&folder, port);

    assert!(poll_durability(&slot).detail.is_some());
    let reading = poll_durability(&slot);
    assert_eq!(reading.state, RecordingDurabilityState::Pushed);
    assert_eq!(reading.detail, None, "a resolved problem kept warning");
    let _ = std::fs::remove_dir_all(&folder);
}

/// The matrix's "engine query fails" row (NFR-34): a transient read failure
/// keeps the LAST KNOWN state — never `local` after `pushed`, never an error
/// on a poll the banner depends on — and spends exactly ONE log line on the
/// outage. The `degraded` latch is what makes that one line one line: it is
/// set by the first failure and cleared by the next success, so an hour of
/// failures is one `warn` and a SECOND outage is still heard.
#[test]
fn a_failed_engine_read_keeps_the_last_known_state_and_logs_once() {
    let folder = scan_temp_dir("rec-41-6-degrade");
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(true, true, false),
        Err("the index is locked".to_owned()),
        Err("the index is locked".to_owned()),
        Err("the index is locked".to_owned()),
        facts(true, true, false),
    ]));
    let reader = RecordingDurabilityReader::new("profile-1".to_owned(), port, None);

    assert_eq!(reader.read(&folder).state, RecordingDurabilityState::Pushed);
    assert!(!reader.is_degraded());

    for turn in 0..3 {
        let reading = reader.read(&folder);
        assert_eq!(
            reading.state,
            RecordingDurabilityState::Pushed,
            "failure {turn} lost the last known state"
        );
        assert!(
            reader.is_degraded(),
            "the outage must latch after the first line"
        );
    }

    assert_eq!(reader.read(&folder).state, RecordingDurabilityState::Pushed);
    assert!(
        !reader.is_degraded(),
        "a recovered engine must be able to report a NEW outage"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The matrix's no-session rows: with nothing recording — an iOS build, a
/// build without the recording capability, or simply before the first start
/// — the snapshot is the honest idle default, and its durability is `local`
/// with nothing to explain.
#[test]
fn the_idle_snapshot_reads_local_with_no_reason() {
    assert_eq!(
        RecordingStatusVm::idle().durability,
        RecordingDurabilityVm::local()
    );
    let empty: Mutex<Option<RecordingRun>> = Mutex::new(None);
    assert!(live_snapshot(&empty).is_none());
}

// --- Story 42.1: a session is a row -------------------------------------

/// A session id exactly as Story 40.3 mints one: `<device>-<session>`, both
/// halves Crockford and therefore `-`-free.
const INDEXED_SESSION_ID: &str = "01JQDEVICE0000000000000000-01JQSESSION000000000000000";

/// The device half of [`INDEXED_SESSION_ID`], spelled out rather than derived,
/// so a broken split is a failing test and not a matching bug.
const INDEXED_DEVICE_ID: &str = "01JQDEVICE0000000000000000";

/// The wall-clock start every indexed test session carries.
///
/// Deliberately a date in the PAST, and never today's: `finalize` stamps
/// `endedAt` from the real clock, so a fixture whose start is in the future
/// produces a completed row that ended before it began. Today's date did
/// exactly that — the suite runs on a macOS host west of UTC, where
/// 10:00+02:00 on the current day is still hours away — and the assertion
/// below would have started passing on its own a few hours later, which is
/// the worst way for a test to be wrong.
const INDEXED_STARTED_AT: &str = "2026-01-02T10:00:00+02:00";

/// The metadata an indexed test session carries, covering every column the
/// completion row is supposed to fill: two plain-text fields, a free-text
/// one, a tag list and a custom pair.
fn indexed_meta() -> keeper_recordings::recording::SessionMeta {
    keeper_recordings::recording::SessionMeta {
        session_id: Some(INDEXED_SESSION_ID.to_owned()),
        title: Some("Weekly sync".to_owned()),
        participants: Some("Ada, Grace".to_owned()),
        note: Some("recorded for the archive".to_owned()),
        tags: Some(vec!["standup".to_owned(), "eng".to_owned()]),
        custom: Some(vec![keeper_recordings::recording::SessionMetaField {
            name: "room".to_owned(),
            value: "Blue".to_owned(),
        }]),
        linked_note: None,
        unlocked: false,
    }
}

/// One write a session made into the archive, in the order it was made.
///
/// The row types carry `PartialEq`, so whole-row equality is available — but
/// the assertions that matter here are counts and individual columns (is the
/// path relative? does the root kind name the folder case?), which is what the
/// accessors below are shaped for.
#[derive(Debug, Clone, PartialEq)]
enum ArchiveWrite {
    Started(RecordingRow),
    Segment(RecordingSegmentRow),
    Finalized(RecordingRow),
    Durability(String, RecordingDurabilityState),
    Moved(String, String),
}

/// A [`RecordingArchivePort`] that writes into a `Vec` (Story 42.1).
///
/// The story's acceptance is stated in counts — one insert per start, one row
/// per closed segment, one completion per finalize, one update per durability
/// MOVE — and a count needs something to count. A real
/// [`keeper_core::archive::ArchiveHandle`] would answer the same questions
/// with a channel, a writer task and a SQLite file; this answers them on the
/// same seam the production path calls.
#[derive(Default)]
struct ArchiveSpy {
    writes: Mutex<Vec<ArchiveWrite>>,
}

impl ArchiveSpy {
    fn writes(&self) -> Vec<ArchiveWrite> {
        self.writes.lock().expect("lock archive writes").clone()
    }

    fn push(&self, write: ArchiveWrite) {
        self.writes.lock().expect("lock archive writes").push(write);
    }

    /// The start inserts, in order.
    fn starts(&self) -> Vec<RecordingRow> {
        self.writes()
            .into_iter()
            .filter_map(|write| match write {
                ArchiveWrite::Started(row) => Some(row),
                _ => None,
            })
            .collect()
    }

    /// The completion upserts, in order.
    fn completions(&self) -> Vec<RecordingRow> {
        self.writes()
            .into_iter()
            .filter_map(|write| match write {
                ArchiveWrite::Finalized(row) => Some(row),
                _ => None,
            })
            .collect()
    }

    /// The segment rows, in the order the rotations closed.
    fn segments(&self) -> Vec<RecordingSegmentRow> {
        self.writes()
            .into_iter()
            .filter_map(|write| match write {
                ArchiveWrite::Segment(row) => Some(row),
                _ => None,
            })
            .collect()
    }

    /// The durability updates, in the order the floor climbed.
    fn durability_updates(&self) -> Vec<(String, RecordingDurabilityState)> {
        self.writes()
            .into_iter()
            .filter_map(|write| match write {
                ArchiveWrite::Durability(session_id, state) => Some((session_id, state)),
                _ => None,
            })
            .collect()
    }

    /// The retitle repoints, in order: `(session_id, relative_path)`.
    fn moves(&self) -> Vec<(String, String)> {
        self.writes()
            .into_iter()
            .filter_map(|write| match write {
                ArchiveWrite::Moved(session_id, relative_path) => Some((session_id, relative_path)),
                _ => None,
            })
            .collect()
    }
}

impl RecordingArchivePort for ArchiveSpy {
    fn record_started(&self, row: RecordingRow) {
        self.push(ArchiveWrite::Started(row));
    }

    fn record_segment(&self, row: RecordingSegmentRow) {
        self.push(ArchiveWrite::Segment(row));
    }

    fn record_finalized(&self, row: RecordingRow) {
        self.push(ArchiveWrite::Finalized(row));
    }

    fn record_durability(&self, session_id: &str, state: RecordingDurabilityState) {
        self.push(ArchiveWrite::Durability(session_id.to_owned(), state));
    }

    fn record_moved(&self, session_id: &str, relative_path: &str) {
        self.push(ArchiveWrite::Moved(
            session_id.to_owned(),
            relative_path.to_owned(),
        ));
    }
}

/// An archive whose writer channel is closed: every send is accepted and goes
/// nowhere, which is precisely what
/// [`keeper_core::archive::ArchiveHandle`] does once its task has ended.
///
/// It counts the attempts rather than the writes, because the port contract is
/// infallible by design — the only failure a caller can express is that the
/// write went nowhere, and the only thing worth proving is that every send
/// SITE still ran and the recorder could not tell.
#[derive(Default)]
struct DroppingArchive {
    attempts: Mutex<usize>,
}

impl DroppingArchive {
    fn attempts(&self) -> usize {
        *self.attempts.lock().expect("lock dropped attempts")
    }

    fn drop_one(&self) {
        *self.attempts.lock().expect("lock dropped attempts") += 1;
    }
}

impl RecordingArchivePort for DroppingArchive {
    fn record_started(&self, _row: RecordingRow) {
        self.drop_one();
    }

    fn record_segment(&self, _row: RecordingSegmentRow) {
        self.drop_one();
    }

    fn record_finalized(&self, _row: RecordingRow) {
        self.drop_one();
    }

    fn record_durability(&self, _session_id: &str, _state: RecordingDurabilityState) {
        self.drop_one();
    }

    fn record_moved(&self, _session_id: &str, _relative_path: &str) {
        self.drop_one();
    }
}

/// The archive half `recording_start` builds, over an arbitrary port.
fn archive_session(
    port: Arc<dyn RecordingArchivePort>,
    destination: &RecordingDestination,
) -> Arc<RecordingArchiveSession> {
    Arc::new(RecordingArchiveSession::open(
        port,
        INDEXED_SESSION_ID.to_owned(),
        destination,
        "hevc".to_owned(),
        30,
    ))
}

/// The matrix's session-start row: one insert, and every path in it RELATIVE
/// to the destination root — which is what lets a retitle move the folder and
/// a clone carry the tree onto another machine without invalidating the row.
#[test]
fn a_session_start_indexes_exactly_one_row_with_a_relative_path() {
    let root = scan_temp_dir("rec-42-1-start");
    // The template nests since Story 40.3, so the relative path is a path and
    // not a basename — the case a `file_name()` shortcut would get wrong.
    let folder = root.join("2026").join("2026-01-02 1000");
    std::fs::create_dir_all(root.join("2026")).expect("the template's year level");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &profile_destination(&root));
    let sink = recording_sink_indexed(&folder, None, Some(archive.clone()));

    archive.started(&sink.manifest);

    let rows = spy.starts();
    assert_eq!(rows.len(), 1, "a start is one insert");
    assert_eq!(spy.writes().len(), 1, "a start writes nothing else");
    let row = &rows[0];
    assert_eq!(row.session_id, INDEXED_SESSION_ID);
    assert_eq!(row.device_id.as_deref(), Some(INDEXED_DEVICE_ID));
    assert_eq!(row.relative_path, "2026/2026-01-02 1000");
    assert!(
        !Path::new(&row.relative_path).is_absolute(),
        "an absolute path reached a column"
    );
    assert!(
        !row.relative_path.contains(&*root.to_string_lossy()),
        "the row carries the machine's own root: {}",
        row.relative_path
    );
    assert_eq!(row.root_kind, "profile");
    assert_eq!(row.profile_id.as_deref(), Some("profile-1"));
    assert_eq!(
        row.started_ts,
        Some(
            DateTime::parse_from_rfc3339(INDEXED_STARTED_AT)
                .expect("the fixture stamp parses")
                .timestamp_millis()
        ),
        "the row's start is the manifest's own stamp, in epoch ms"
    );
    assert_eq!(
        row.ended_ts, None,
        "a session that just began has not ended"
    );
    assert_eq!(row.title.as_deref(), Some("Weekly sync"));
    assert_eq!(
        row.participants_json.as_deref(),
        Some(r#""Ada, Grace""#),
        "participants is free text, stored as the JSON string it is"
    );
    assert_eq!(row.note.as_deref(), Some("recorded for the archive"));
    assert_eq!(row.tags_json.as_deref(), Some(r#"["standup","eng"]"#));
    assert_eq!(
        row.custom_json.as_deref(),
        Some(r#"[{"name":"room","value":"Blue"}]"#)
    );
    assert_eq!(row.codec.as_deref(), Some("hevc"));
    assert_eq!(row.fps, Some(30));
    assert_eq!(
        row.durability, "local",
        "a session that has just begun is on this Mac and nowhere else"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The AC's four-hour session, counted: 48 rotations are 48 segment rows and
/// not one extra insert. The sink indexes segments and the completion; the
/// session's insert belongs to the start path and the sink must not repeat it.
#[test]
fn forty_eight_rotations_index_forty_eight_segment_rows_and_no_extra_insert() {
    let root = scan_temp_dir("rec-42-1-rotations");
    let folder = root.join("keeper-rec session");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &profile_destination(&root));
    let port = Arc::new(CountingSyncPort::new());
    let sync = begin_recording_sync(&profile_destination(&root), "mov", Some(port.clone()))
        .expect("the sync seam");
    let mut sink = recording_sink_indexed(&folder, Some(sync), Some(archive));

    sink.handle(RecordingEvent::PreflightStarted);
    sink.handle(RecordingEvent::CaptureStarted);
    for index in 0..48 {
        close_segment(&mut sink, index);
    }

    let segments = spy.segments();
    assert_eq!(segments.len(), 48, "one row per closed segment");
    assert_eq!(
        spy.starts().len(),
        0,
        "the sink inserted a session row; that is the start path's write"
    );
    assert_eq!(
        spy.completions().len(),
        0,
        "a live session was completed mid-recording"
    );
    assert_eq!(
        segments[7].relative_path, "keeper-rec session/screen-0007.mov",
        "a segment row must name the file relative to the destination root"
    );
    assert_eq!(segments[7].index, 7);
    assert_eq!(segments[7].track, "screen");
    assert_eq!(segments[7].bytes, 64);
    assert_eq!(segments[7].pts_start, Some(7.0));
    assert_eq!(segments[7].pts_end, Some(8.0));
    assert!(
        segments[7].closed_ts.is_some_and(|ts| ts > 0),
        "a closed segment is stamped with when this host saw it close"
    );
    assert_eq!(segments[7].session_id, INDEXED_SESSION_ID);
    assert!(
        segments
            .iter()
            .all(|row| !Path::new(&row.relative_path).is_absolute()),
        "an absolute path reached a segment row"
    );

    sink.handle(RecordingEvent::Stopping);
    sink.handle(RecordingEvent::Finalized);
    assert_eq!(spy.segments().len(), 48, "finalizing invented a segment");
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's duplicate-finalize row, answered honestly at THIS seam.
///
/// The sink sends exactly ONE completion per session, and it cannot be made to
/// send two through its own front door: `handle` only finalizes on a terminal
/// transition, and the machine rejects a second terminal event, so the second
/// `Finalized` never reaches `finalize` at all. Called directly — which the
/// production path never does — `finalize` finds a session that is closed, and
/// nobody gets that into the hand a second time.
#[test]
fn finalize_sends_one_completion_and_a_repeat_sends_none() {
    let root = scan_temp_dir("rec-42-1-finalize");
    let folder = root.join("keeper-rec session");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &folder_destination(&root));
    let mut sink = recording_sink_indexed(&folder, None, Some(archive));

    drive_synthetic_session(&mut sink, 3);

    let completions = spy.completions();
    assert_eq!(completions.len(), 1, "a session completes its row once");
    let row = &completions[0];
    assert_eq!(row.session_id, INDEXED_SESSION_ID);
    assert_eq!(row.relative_path, "keeper-rec session");
    assert_eq!(row.title.as_deref(), Some("Weekly sync"));
    assert_eq!(row.participants_json.as_deref(), Some(r#""Ada, Grace""#));
    assert_eq!(row.note.as_deref(), Some("recorded for the archive"));
    assert_eq!(row.tags_json.as_deref(), Some(r#"["standup","eng"]"#));
    assert_eq!(
        row.custom_json.as_deref(),
        Some(r#"[{"name":"room","value":"Blue"}]"#)
    );
    assert_eq!(row.codec.as_deref(), Some("hevc"));
    assert_eq!(row.fps, Some(30));
    assert_eq!(row.width, None, "nothing in this app knows the frame size");
    assert_eq!(row.height, None);
    assert_eq!(
        row.manifest_version,
        keeper_recordings::recording::MANIFEST_VERSION
    );
    // Unwrapped rather than compared as `Option`s: `Some(_) >= None` is
    // true, so an `Option` comparison here would still pass if the start
    // stamp stopped being parsed at all.
    let started = row
        .started_ts
        .expect("a completed row must carry when the session began");
    let ended = row
        .ended_ts
        .expect("a completed row must carry when the session ended");
    assert!(
        ended >= started,
        "the session ended before it began: {ended} < {started}"
    );

    // A second terminal event: the machine rejects it, so nothing downstream
    // of the transition happens — no manifest write, no completion.
    sink.handle(RecordingEvent::Finalized);
    assert_eq!(
        spy.completions().len(),
        1,
        "a second terminal event reached the archive through the sink"
    );

    // The direct call the production path never makes.
    let written = std::fs::read(folder.join("manifest.json")).expect("a manifest");
    sink.finalize();
    assert_eq!(spy.completions().len(), 1, "it is closed once");
    assert_eq!(
        std::fs::read(folder.join("manifest.json")).expect("a manifest"),
        written
    );
    let _ = std::fs::remove_dir_all(&root);
}

// --- the recording note stub (Story 42.4) --------------------------------

/// A device half plus a session half, distinct per session so the two-in-a-
/// minute test is not secretly testing one session twice.
const STUB_SESSION_A: &str = "01JQDEVICE0000000000000000-01JQSTUBAAAA00000000000000";
const STUB_SESSION_B: &str = "01JQDEVICE0000000000000000-01JQSTUBBBBB00000000000000";

/// A sink over a session with a CHOSEN identity and title.
///
/// [`recording_sink_indexed`] fixes both, which is right for the archive
/// tests and wrong here: a stub is found by its `session:` field, so two
/// sessions sharing one id would make the second look like a re-finalize of
/// the first and hide exactly the collision AC5 is about.
fn note_stub_sink(folder: &Path, session_id: &str, title: Option<&str>) -> RecordingSink {
    let manifest = SessionManifest::create_with_meta(
        folder.to_path_buf(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(keeper_recordings::recording::SessionMeta {
            session_id: Some(session_id.to_owned()),
            title: title.map(str::to_owned),
            participants: Some("Ada, Grace".to_owned()),
            note: None,
            tags: Some(vec!["standup".to_owned(), "eng".to_owned()]),
            custom: None,
            linked_note: None,
            unlocked: false,
        }),
        Some(INDEXED_STARTED_AT.to_owned()),
    )
    .expect("create session folder + manifest");
    RecordingSink {
        machine: RecordingSession::new(),
        manifest,
        status: Arc::new(Mutex::new(RecordingStatusVm::idle())),
        platform: Arc::new(CapturingPlatform::new()),
        sync: None,
        archive: None,
        mic_lost: Box::new(|_: MicLossCause| {}),
        mic_lost_reported: [false; 3],
        silent: keeper_recorder::silence::SilentTime::default(),
        clock: SessionClock::default(),
        writers: None,
        lock: None,
    }
}

/// The `.md` names in a directory, sorted — what a human would see.
fn markdown_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read the stub directory")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".md"))
        .collect();
    names.sort();
    names
}

/// A vault at `<local_path>/notes`, as the registry would hold one. Roots are
/// canonical there, so they are canonical here — on macOS `/var` is a symlink
/// to `/private/var`, and a test that skipped this would compare a path
/// against a prefix it does not literally start with.
fn stub_vault(local_path: &Path) -> crate::notes_vault::Vault {
    let root = local_path.join("notes");
    std::fs::create_dir_all(&root).expect("vault root");
    crate::notes_vault::Vault {
        id: "profile-under-test".to_owned(),
        name: "tgdrive".to_owned(),
        root,
        local_path: local_path.to_path_buf(),
        config: crate::notes_vault::VaultConfig::default(),
        excludes: Arc::new(
            keeper_folder::exclude::ExcludeSet::new(&[]).expect("built-in excludes"),
        ),
    }
}

/// A canonical scratch root, so every `strip_prefix` in these tests compares
/// paths that were spelled the same way.
fn stub_temp_root(tag: &str) -> PathBuf {
    scan_temp_dir(tag)
        .canonicalize()
        .expect("canonical scratch root")
}

/// AC1 at the seam that actually writes the file: stopping a recording leaves
/// exactly ONE stub, and its frontmatter round-trips through the notes parser
/// — every key read back unchanged, and the body offset exact to the byte.
/// Not "it parses".
#[test]
fn stopping_a_recording_leaves_one_stub_whose_frontmatter_round_trips() {
    let root = stub_temp_root("rec-42-4-roundtrip");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));

    drive_synthetic_session(&mut sink, 2);

    assert_eq!(
        markdown_names(&root),
        vec!["2026-01-02-weekly-sync.md".to_owned()],
        "one stub, named from the session's own title and start date"
    );
    let source = std::fs::read_to_string(root.join("2026-01-02-weekly-sync.md"))
        .expect("the stub is on disk");
    let (fm, body) = Frontmatter::parse(&source);

    assert_eq!(fm.as_string("title"), Some("Weekly sync"));
    assert_eq!(fm.as_string("date"), Some("2026-01-02"));
    assert_eq!(fm.as_string("start"), Some("10:00"));
    assert_eq!(fm.as_string("participants"), Some("Ada, Grace"));
    assert_eq!(
        fm.as_list("tags"),
        Some(vec![
            "standup".to_owned(),
            "eng".to_owned(),
            "recordings".to_owned()
        ]),
        "the session's own tags are carried as stored and keep their order — 42.5 owns \
             resolving them — and story 43.2 appends the one keeper owns, last, because the \
             head of a truncated property row should be the tag the writer chose"
    );
    assert_eq!(
        fm.as_string("session"),
        Some(STUB_SESSION_A),
        "the link carries the immutable identity a retitle leaves alone"
    );
    assert_eq!(
        fm.as_string("recording"),
        Some("keeper-rec session"),
        "and the recording is named relative to the directory they share"
    );
    // The session ended when the sink said so, so these are asserted for
    // presence rather than value — the composer's own tests fix the format.
    assert!(fm.as_string("end").is_some(), "the end time is recorded");
    assert!(fm.as_string("duration").is_some());
    // Story 44.2: the body opens as the recording. Both closed segments are
    // embedded, in the ledger's order, BELOW the heading — `manifest.json`
    // is in `files:` and is not embedded. Asserted here as well as in the
    // composer's own tests because this is the seam that decides what the
    // body actually carries: one keeper-media block naming the session
    // (Epic 88, AD-357), never a path joined onto a root.
    assert_eq!(
        &source[body..],
        format!(
            "\n# Weekly sync\n\n{}\n",
            keeper_notes::media_block::session_block(
                "01JQDEVICE0000000000000000-01JQSTUBAAAA00000000000000"
            )
        ),
        "the WHOLE body, so nothing can be reordered without failing here: the body \
             offset is exact, the prose is byte-identical, and the heading is still the \
             first line. An embed above it would become the note's displayed title, \
             because `note_title` falls back to the body's first line"
    );

    // AC4, at the seam where an absolute path could actually get in: the
    // shell knows one and the note must not.
    assert!(
        !source.contains(&root.to_string_lossy().into_owned()),
        "the destination root reached the stub"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// AC5 through the real mechanism: the second stub's name comes from READING
/// the directory the first one is already in. Both sessions carry the same
/// title and the same minute-resolution start stamp, which is exactly the
/// input that would collide if a stamp were treated as a name.
#[test]
fn two_sessions_in_the_same_minute_get_two_stubs_and_neither_is_overwritten() {
    let root = stub_temp_root("rec-42-4-collide");
    let mut first = note_stub_sink(
        &root.join("keeper-rec session a"),
        STUB_SESSION_A,
        Some("Weekly sync"),
    );
    let mut second = note_stub_sink(
        &root.join("keeper-rec session b"),
        STUB_SESSION_B,
        Some("Weekly sync"),
    );

    drive_synthetic_session(&mut first, 1);
    drive_synthetic_session(&mut second, 1);

    assert_eq!(
        markdown_names(&root),
        vec![
            "2026-01-02-weekly-sync-2.md".to_owned(),
            "2026-01-02-weekly-sync.md".to_owned(),
        ],
        "the second stub took a free name instead of the first one's"
    );
    // And they are two different sessions' notes, not one written twice.
    let one = std::fs::read_to_string(root.join("2026-01-02-weekly-sync.md")).expect("first");
    let two = std::fs::read_to_string(root.join("2026-01-02-weekly-sync-2.md")).expect("second");
    assert_eq!(
        Frontmatter::parse(&one).0.as_string("session"),
        Some(STUB_SESSION_A)
    );
    assert_eq!(
        Frontmatter::parse(&two).0.as_string("session"),
        Some(STUB_SESSION_B)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's re-finalize row. What must survive is not the file but what
/// the user put in it, so the stub is edited first: a second write would be
/// invisible if the bytes were still keeper's own.
#[test]
fn a_re_finalize_leaves_an_existing_stub_alone_and_does_not_write_a_second() {
    let root = stub_temp_root("rec-42-4-refinalize");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));

    drive_synthetic_session(&mut sink, 1);
    let path = root.join("2026-01-02-weekly-sync.md");
    let composed = std::fs::read_to_string(&path).expect("the first stub");
    let edited = format!("{composed}They agreed to ship on Friday.\n");
    std::fs::write(&path, &edited).expect("the user types");

    // The direct call the production path never makes (the machine rejects a
    // second terminal event) — so the guard is proved rather than assumed.
    sink.finalize();

    assert_eq!(
        markdown_names(&root),
        vec!["2026-01-02-weekly-sync.md".to_owned()],
        "a re-finalize wrote a second stub"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("still there"),
        edited,
        "a re-finalize overwrote what the user had written"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's write-failure row: logged, and never a recording failure.
/// The destination is a regular file, so `create_dir_all` refuses it on every
/// platform — a read-only volume would need root, and a permission bit does
/// not stop one.
#[test]
fn a_stub_that_cannot_be_written_is_swallowed_and_the_session_stays_finalized() {
    let root = stub_temp_root("rec-42-4-writefail");
    let folder = root.join("keeper-rec session");
    let blocked = root.join("blocked");
    std::fs::write(&blocked, b"not a directory").expect("the obstruction");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    sink.manifest
        .set_ended_at("2026-01-02T11:00:00+02:00".to_owned());
    sink.manifest.write().expect("terminal manifest");

    let dest = StubDestination {
        dir: blocked.clone(),
        anchor: root.clone(),
        vault: None,
    };
    // The whole assertion of "never surfaced": this returns nothing, so there
    // is no failure for the recording path to react to.
    write_recording_note_stub(&sink.manifest, &dest);

    assert!(
        markdown_names(&root).is_empty(),
        "a stub appeared despite the write failing"
    );
    assert_eq!(
        std::fs::read_to_string(&blocked).expect("still a file"),
        "not a directory",
        "the obstruction was clobbered"
    );
    assert!(
        SessionManifest::load(&folder).is_ok(),
        "the session is finalized and its manifest is untouched"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The vault branch. `RecordingsConfig::validate` refuses a recordings root
/// that overlaps the vault, so the stub lands in a SIBLING subtree — and this
/// asserts the negative too, because "in the vault" and "not in the
/// recordings folder" are two claims and only one of them is obvious.
#[test]
fn a_vault_destination_writes_into_a_notes_subtree_and_never_into_the_recordings_folder() {
    let root = stub_temp_root("rec-42-4-vault");
    let recordings = root.join("recordings");
    std::fs::create_dir_all(&recordings).expect("recordings root");
    let folder = recordings.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    sink.manifest
        .set_ended_at("2026-01-02T11:00:00+02:00".to_owned());

    let vault = stub_vault(&root);
    let dest = stub_destination(&recordings, Some(vault.clone()));
    write_recording_note_stub(&sink.manifest, &dest);

    let landed = vault
        .root
        .join("recordings")
        .join("2026-01-02-weekly-sync.md");
    assert!(landed.is_file(), "the stub is in a subtree of the vault");
    assert!(
        markdown_names(&recordings).is_empty(),
        "a note was written into the recordings folder the profile refuses to overlap"
    );

    let source = std::fs::read_to_string(&landed).expect("the stub");
    let (fm, _) = Frontmatter::parse(&source);
    assert_eq!(
        fm.as_string("recording"),
        Some("recordings/keeper-rec session"),
        "inside a vault, the recording is named relative to the synced folder — the unit \
             that gets cloned to the other machine"
    );
    assert!(
        !source.contains(&root.to_string_lossy().into_owned()),
        "the profile root reached the stub"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// C-H1: the vault's `recordings/` is a link out of the vault that
/// already holds the very name the stub would take. The refused listing
/// is not read as "nothing taken": no stub is written, and the file it
/// could not see keeps its bytes.
#[cfg(unix)]
#[test]
fn a_stub_is_never_written_over_a_file_behind_a_link_keeper_does_not_follow() {
    let root = stub_temp_root("rec-c-h1-link-out");
    let recordings = root.join("recordings");
    std::fs::create_dir_all(&recordings).expect("recordings root");
    let folder = recordings.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    sink.manifest
        .set_ended_at("2026-01-02T11:00:00+02:00".to_owned());
    let vault = stub_vault(&root);
    let outside = root.join("elsewhere");
    std::fs::create_dir_all(&outside).expect("a folder outside the vault");
    std::fs::write(outside.join("2026-01-02-weekly-sync.md"), "THEIRS").expect("their note");
    std::os::unix::fs::symlink(&outside, vault.root.join("recordings")).expect("the link");

    let dest = stub_destination(&recordings, Some(vault));
    write_recording_note_stub(&sink.manifest, &dest);

    assert_eq!(
        std::fs::read_to_string(outside.join("2026-01-02-weekly-sync.md")).expect("theirs"),
        "THEIRS",
        "a stub was written over a file the name check never saw"
    );
    assert_eq!(
        markdown_names(&outside),
        vec!["2026-01-02-weekly-sync.md".to_owned()]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The plain-folder branch: beside the session folder, meaning in its parent
/// — which is also why two sessions can collide there at all.
#[test]
fn a_plain_folder_destination_writes_the_stub_beside_the_session_folder() {
    let root = stub_temp_root("rec-42-4-beside");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    sink.manifest
        .set_ended_at("2026-01-02T11:00:00+02:00".to_owned());

    let dest = stub_destination(&root, None);
    assert_eq!(dest.dir, root, "beside means the parent, not inside");
    write_recording_note_stub(&sink.manifest, &dest);

    assert!(root.join("2026-01-02-weekly-sync.md").is_file());
    assert!(
        markdown_names(&folder).is_empty(),
        "the stub went inside the session folder rather than beside it"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The untitled row, end to end: a date for a title and never a blank
/// heading, with the filename saying the date once rather than twice.
#[test]
fn an_untitled_session_gets_a_dated_stub_with_a_real_heading() {
    let root = stub_temp_root("rec-42-4-untitled");
    let folder = root.join("keeper-rec 2026-01-02 10.00.00");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, None);

    drive_synthetic_session(&mut sink, 1);

    let source = std::fs::read_to_string(root.join("2026-01-02-untitled.md"))
        .expect("an untitled session still gets a named stub");
    let (fm, body) = Frontmatter::parse(&source);
    assert_eq!(fm.as_string("title"), Some("2026-01-02"));
    // The whole body, not a substring: the heading must stay the FIRST line,
    // because `notes_vault::note_title` falls back to it and an embed above
    // it would become the note's displayed name (story 44.2). The embed is
    // here because `drive_synthetic_session` closes a real `.mov`.
    assert_eq!(
        &source[body..],
        format!(
            "\n# 2026-01-02\n\n{}\n",
            keeper_notes::media_block::session_block(
                "01JQDEVICE0000000000000000-01JQSTUBAAAA00000000000000"
            )
        )
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Dismiss deletes a stub nobody touched. `false` afterwards, because there
/// is nothing left to dismiss — the surface treats that as "already gone",
/// never as a failure.
#[test]
fn dismissing_an_untouched_stub_leaves_no_file() {
    let root = stub_temp_root("rec-42-4-dismiss-clean");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    drive_synthetic_session(&mut sink, 1);

    let lookup = stub_lookup(&folder)
        .expect("the manifest loads")
        .expect("the session has an identity");
    let path = locate_stub(&folder, &lookup.dest, &lookup.session_id).expect("the stub");

    assert!(dismiss_stub(&lookup, &path), "an untouched stub is deleted");
    assert!(!path.exists(), "AC3: no file remains");
    assert!(
        markdown_names(&root).is_empty(),
        "and nothing was left behind under another name — no trash copy"
    );
    assert!(
        locate_stub(&folder, &lookup.dest, &lookup.session_id).is_none(),
        "a second dismissal has nothing to find"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The mistake this whole mechanism exists to make impossible. Every edit
/// below is one byte or one line away from what keeper composed, because a
/// check that only caught wholesale rewrites would not be a check.
#[test]
fn dismissing_a_stub_the_user_edited_keeps_the_file() {
    let root = stub_temp_root("rec-42-4-dismiss-edited");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    drive_synthetic_session(&mut sink, 1);

    let lookup = stub_lookup(&folder)
        .expect("the manifest loads")
        .expect("the session has an identity");
    let path = locate_stub(&folder, &lookup.dest, &lookup.session_id).expect("the stub");
    let composed = std::fs::read_to_string(&path).expect("the stub");

    for edit in [
        format!("{composed}Ship on Friday.\n"),
        format!("{composed} "),
        composed.replace("# Weekly sync", "# Weekly sync (moved)"),
    ] {
        std::fs::write(&path, &edit).expect("the user types");
        assert!(
            !dismiss_stub(&lookup, &path),
            "an edited stub was deleted: {edit:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("still there"),
            edit,
            "and it must be left exactly as they left it"
        );
    }

    // The other direction, so the test above cannot be passing by refusing
    // everything: restored to the composed bytes, it becomes deletable again.
    std::fs::write(&path, &composed).expect("restore");
    assert!(dismiss_stub(&lookup, &path));
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's edit-then-save row, through the commands the surface calls.
/// Also the wiring proof: the getter, the writer and the dismisser agree
/// about which file they are all talking about.
#[tokio::test]
async fn the_stub_commands_read_save_and_then_refuse_to_delete_what_was_saved() {
    let root = stub_temp_root("rec-42-4-commands");
    let folder = root.join("keeper-rec session");
    let mut sink = note_stub_sink(&folder, STUB_SESSION_A, Some("Weekly sync"));
    drive_synthetic_session(&mut sink, 1);
    let folder_arg = folder.to_string_lossy().into_owned();

    let stub = recording_note_stub(folder_arg.clone())
        .await
        .expect("the getter succeeds")
        .expect("a stub is waiting");
    assert_eq!(stub.session_id, STUB_SESSION_A);
    assert_eq!(stub.filename, "2026-01-02-weekly-sync.md");
    assert_eq!(stub.relative_path, "2026-01-02-weekly-sync.md");
    assert!(!stub.in_vault);
    // The offset splits the file the way the surface splits it: block on one
    // side, prose on the other, and no way to type into the block. Sliced in
    // UTF-16 exactly as JavaScript would, so an offset that landed inside a
    // surrogate pair fails here rather than in a textarea.
    let units: Vec<u16> = stub.contents.encode_utf16().collect();
    let head = String::from_utf16(&units[..stub.body_offset as usize])
        .expect("the split lands on a character boundary");
    assert!(
        head.ends_with("---\n\n"),
        "the head is keeper's block plus its separator: {head:?}"
    );
    let body = &stub.contents[head.len()..];
    // Story 44.2: the one closed segment is embedded under the heading, and
    // the blank line after it is the line the surface's caret lands on —
    // `setSelectionRange(value.length, …)` on exactly this string. Which is
    // why the sentence appended below goes UNDER the recording rather than
    // shoving it down the page.
    assert_eq!(
        body,
        format!(
            "# Weekly sync\n\n{}\n",
            keeper_notes::media_block::session_block(
                "01JQDEVICE0000000000000000-01JQSTUBAAAA00000000000000"
            )
        ),
        "the WHOLE body: heading first, then the recording, then the blank line the \
             caret lands on. An embed above the heading would become the note's title"
    );

    recording_note_stub_save(folder_arg.clone(), format!("{head}{body}Ship on Friday.\n"))
        .await
        .expect("saving the user's words succeeds");

    let saved = recording_note_stub(folder_arg.clone())
        .await
        .expect("the getter succeeds")
        .expect("the stub is still there");
    assert!(
        saved.contents.ends_with("Ship on Friday.\n"),
        "the getter returns what is on disk, not what would be composed"
    );

    assert!(
        !recording_note_stub_dismiss(folder_arg)
            .await
            .expect("dismissing succeeds"),
        "a saved note is kept"
    );
    assert!(
        root.join("2026-01-02-weekly-sync.md").is_file(),
        "and it is still on disk"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's durability row: the column follows 41.6's floor, and follows
/// it exactly once per rung. A ~1 Hz poll of a settled session must not write
/// 3600 identical updates an hour — the send site sits inside the one `if`
/// that assigns the floor, so "the state changed" and "a write happens" are
/// the same event by construction.
#[test]
fn a_durability_climb_writes_once_per_rung_and_a_repeated_reading_writes_nothing() {
    let folder = scan_temp_dir("rec-42-1-durability");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &profile_destination(&folder));
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(false, false, false),
        facts(false, false, false),
        facts(true, false, false),
        facts(true, false, false),
        facts(true, true, false),
        facts(true, true, false),
        facts(true, true, true),
        facts(true, true, true),
    ]));
    let slot = durability_slot_indexed(&folder, port, Some(archive));

    for _ in 0..8 {
        poll_durability(&slot);
    }

    let updates = spy.durability_updates();
    assert_eq!(
        updates.iter().map(|(_, state)| *state).collect::<Vec<_>>(),
        vec![
            RecordingDurabilityState::Committed,
            RecordingDurabilityState::Pushed,
            RecordingDurabilityState::Verified,
        ],
        "one update per rung the floor actually climbed, and nothing for the \
             four polls that observed a state the session was already at"
    );
    assert!(
        updates
            .iter()
            .all(|(session_id, _)| session_id == INDEXED_SESSION_ID),
        "an update named a session other than its own"
    );
    assert_eq!(
        spy.writes().len(),
        3,
        "reading durability inserted or completed something"
    );

    // The floor's own rule, seen from the archive: an engine answer that drops
    // back is not a move, so it is not a write.
    let sliding = Arc::new(ArchiveSpy::default());
    let slid = archive_session(sliding.clone(), &profile_destination(&folder));
    let port = Arc::new(CountingSyncPort::scripted(vec![
        facts(true, true, false),
        facts(true, false, false),
        facts(false, false, false),
    ]));
    let slot = durability_slot_indexed(&folder, port, Some(slid));
    for _ in 0..3 {
        poll_durability(&slot);
    }
    assert_eq!(
        sliding
            .durability_updates()
            .iter()
            .map(|(_, state)| *state)
            .collect::<Vec<_>>(),
        vec![RecordingDurabilityState::Pushed],
        "a regressing engine answer was written as an advance"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The archive is NOT sync (the epic's whole point): a plain folder publishes
/// nothing and asks no engine anything, and is indexed exactly as completely as
/// a profile — with `root_kind` saying which kind of place it is, and no
/// profile named, because there is none.
#[test]
fn a_plain_folder_destination_is_indexed_as_a_folder() {
    let root = scan_temp_dir("rec-42-1-plain-folder");
    let folder = root.join("keeper-rec session");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &folder_destination(&root));
    let port = Arc::new(CountingSyncPort::new());
    assert!(
        begin_recording_sync(&folder_destination(&root), "mov", Some(port.clone())).is_none(),
        "a plain folder has no profile to open a sync seam onto"
    );

    let mut sink = recording_sink_indexed(&folder, None, Some(archive.clone()));
    archive.started(&sink.manifest);
    drive_synthetic_session(&mut sink, 12);

    assert_eq!(spy.starts().len(), 1, "a plain-folder session is indexed");
    assert_eq!(spy.segments().len(), 12);
    assert_eq!(spy.completions().len(), 1);
    for row in spy.starts().iter().chain(spy.completions().iter()) {
        assert_eq!(
            row.root_kind, "folder",
            "the row must say which kind of place it is under"
        );
        assert_eq!(
            row.profile_id, None,
            "a plain folder invented a destination profile"
        );
        assert_eq!(row.relative_path, "keeper-rec session");
    }
    assert!(
        port.calls().is_empty(),
        "indexing asked the sync engine something: {:?}",
        port.calls()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The epic's posture, applied to the index (NFR-34 by analogy with 41.5's
/// refusing engine): an archive whose every write goes nowhere costs the
/// recording nothing. Not one ledger line, not the finalize, not the manifest,
/// not the snapshot — and every send site still ran, so the moment the writer
/// is back the next session indexes normally.
#[test]
fn an_archive_that_drops_every_write_costs_the_recording_nothing() {
    let root = scan_temp_dir("rec-42-1-dropping");
    let folder = root.join("keeper-rec session");
    let dropping = Arc::new(DroppingArchive::default());
    let archive = archive_session(dropping.clone(), &profile_destination(&root));
    let port = Arc::new(CountingSyncPort::new());
    let sync = begin_recording_sync(&profile_destination(&root), "mov", Some(port))
        .expect("the sync seam");

    let mut sink = recording_sink_indexed(&folder, Some(sync), Some(archive.clone()));
    archive.started(&sink.manifest);
    drive_synthetic_session(&mut sink, 48);

    assert_eq!(
        sink.manifest.segments.len(),
        48,
        "a dropped index write cost a ledger line"
    );
    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert_eq!(written.segments.len(), 48);
    assert!(matches!(written.status, ManifestStatus::Finalized));
    assert_eq!(
        status_lock(&sink.status).state,
        RecordingUiState::Finalized,
        "a dropped index write surfaced as a failed session"
    );
    assert_eq!(
        dropping.attempts(),
        50,
        "one start, 48 segments and one completion were all still attempted"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A session recording outside its own destination root cannot be described
/// relative to it, and the rule is absolute: no column may hold an absolute
/// path. So the row is declined rather than written wrong — and the recording
/// is, as ever, untouched.
#[test]
fn a_session_outside_the_destination_root_is_not_indexed_with_an_absolute_path() {
    let root = scan_temp_dir("rec-42-1-outside");
    let destination_root = root.join("recordings");
    std::fs::create_dir_all(&destination_root).expect("destination root");
    let folder = root.join("elsewhere");
    let spy = Arc::new(ArchiveSpy::default());
    let archive = archive_session(spy.clone(), &profile_destination(&destination_root));

    let mut sink = recording_sink_indexed(&folder, None, Some(archive.clone()));
    archive.started(&sink.manifest);
    drive_synthetic_session(&mut sink, 3);

    assert!(
        spy.writes().is_empty(),
        "a path the index cannot make relative was written anyway: {:?}",
        spy.writes()
    );
    let written = SessionManifest::load(&folder).expect("the finalized manifest");
    assert_eq!(written.segments.len(), 3, "the recording is unaffected");
    let _ = std::fs::remove_dir_all(&root);
}

/// The matrix's retitle row (Story 42.1, row 11): a Story 40.4 rename moves
/// the folder, and the row has to follow it. `session_id` is what makes that
/// possible — the row is keyed on the session's identity, not its location —
/// so the move sends the new path and nothing else.
#[test]
fn a_retitle_repoints_the_row_at_the_new_folder_and_leaves_the_identity_alone() {
    let root = scan_temp_dir("rec-42-1-retitle");
    let moved = root.join("2026").join("2026-01-02 1000 Retro");
    // Only the template's year level: `create_with_meta` creates the session
    // folder itself and refuses one that already exists.
    std::fs::create_dir_all(root.join("2026")).expect("the template's year level");
    let manifest = SessionManifest::create_with_meta(
        moved.clone(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(indexed_meta()),
        Some(INDEXED_STARTED_AT.to_owned()),
    )
    .expect("the retitled session's manifest");
    let spy = Arc::new(ArchiveSpy::default());

    index_retitled_session_on(spy.as_ref(), &root, &moved, &manifest);

    assert_eq!(
        spy.moves(),
        vec![(
            INDEXED_SESSION_ID.to_owned(),
            "2026/2026-01-02 1000 Retro".to_owned()
        )],
        "a retitle sends exactly one repoint, keyed on the session's identity"
    );
    assert!(
        spy.starts().is_empty() && spy.completions().is_empty(),
        "a retitle rewrote the whole row instead of just its path: {:?}",
        spy.writes()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A session recorded before Story 40.3 has no minted identity, so its row
/// was keyed on the path it had then. The repoint derives the SAME fallback
/// rule from the new path — which is why it names a different key, and why
/// `fallback_session_id` documents that a legacy session's row stays behind.
/// Pinned rather than left implicit: the alternative reading, that a legacy
/// retitle silently repoints some other session's row, would be a bug.
#[test]
fn a_pre_identity_session_repoints_under_the_documented_legacy_fallback_key() {
    let root = scan_temp_dir("rec-42-1-retitle-legacy");
    let moved = root.join("2026").join("2026-01-02 1000 Retro");
    std::fs::create_dir_all(root.join("2026")).expect("the template's year level");
    let manifest = SessionManifest::create_with_meta(
        moved.clone(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        None,
        Some(INDEXED_STARTED_AT.to_owned()),
    )
    .expect("a session with no minted identity");
    let spy = Arc::new(ArchiveSpy::default());

    index_retitled_session_on(spy.as_ref(), &root, &moved, &manifest);

    assert_eq!(
        spy.moves(),
        vec![(
            "legacy:2026/2026-01-02 1000 Retro".to_owned(),
            "2026/2026-01-02 1000 Retro".to_owned()
        )],
        "the legacy key is derived from the path, with the prefix no minted id can produce"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// No column may hold an absolute path, so a session that cannot be expressed
/// relative to the destination root is not repointed at all — the same
/// refusal the start and segment paths make, at the one other site that
/// writes a path.
#[test]
fn a_retitle_outside_the_destination_root_repoints_nothing() {
    let root = scan_temp_dir("rec-42-1-retitle-outside");
    let destination_root = root.join("destination");
    let moved = root.join("elsewhere");
    std::fs::create_dir_all(&destination_root).expect("the destination root");
    let manifest = SessionManifest::create_with_meta(
        moved.clone(),
        CaptureTarget::display(None),
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        },
        Some(indexed_meta()),
        Some(INDEXED_STARTED_AT.to_owned()),
    )
    .expect("the manifest");
    let spy = Arc::new(ArchiveSpy::default());

    index_retitled_session_on(spy.as_ref(), &destination_root, &moved, &manifest);

    assert!(
        spy.writes().is_empty(),
        "a path the index cannot make relative was repointed anyway: {:?}",
        spy.writes()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The session `id` in `root/2026/12/<name>`, as a start makes it, and what it made.
fn a_start(root: &Path, name: &str, id: &str) -> Made {
    use keeper_recorder::session::create_session_folder;
    use keeper_recordings::recording::path_template::PathTemplate;
    std::fs::create_dir_all(root).expect("a root");
    let devices = SessionDevices {
        system_audio: false,
        microphone: true,
        camera: false,
    };
    let meta = keeper_recordings::recording::SessionMeta {
        session_id: Some(id.to_owned()),
        ..Default::default()
    };
    let now = "2026-12-26T10:00:00+00:00"
        .parse::<DateTime<chrono::Utc>>()
        .expect("a time")
        .with_timezone(&chrono::Local);
    let (_, folder, reservation) = create_session_folder(
        &Arc::default(),
        root,
        &PathTemplate::parse(&format!("a/b/{name}{{seq}}")).expect("a template"),
        &now,
        None,
        |folder| {
            let target = CaptureTarget::audio_only();
            SessionManifest::create_with_meta(folder, target, devices, Some(meta.clone()), None)
        },
    )
    .expect("a session");
    Made {
        data_dir: root.join("data"),
        session_id: id.to_owned(),
        folder,
        above: reservation.made_above.clone(),
        lock: None,
    }
}

/// Taken back is what the start made and nothing else, whatever has come to lie there
/// while it was slow.
#[test]
fn a_start_that_is_taken_back_takes_only_what_is_its_own() {
    let place = tempfile::tempdir().expect("a place");
    let root = place.path().join("rec");

    let made = a_start(&root, "one", "1");
    assert_eq!(made.above, [root.join("a"), root.join("a/b")]);
    made.take_back();
    assert!(!root.join("a").exists(), "all of it was made for this");

    // Folders that were there before stay, empty as they were.
    std::fs::create_dir_all(root.join("a/b")).expect("before");
    let made = a_start(&root, "two", "2");
    made.take_back();
    assert!(!made.folder.exists() && root.join("a/b").is_dir());

    // A file that somebody put in stays, and so does its folder.
    let made = a_start(&root, "three", "3");
    let foreign = made.folder.join("words.txt");
    std::fs::write(&foreign, "mine").expect("a file");
    made.take_back();
    assert_eq!(std::fs::read_to_string(&foreign).expect("there"), "mine");
    assert!(!made.folder.join("manifest.json").exists());

    // Another session that lies there by now stays whole.
    let made = a_start(&root, "four", "4");
    std::fs::remove_file(made.folder.join("manifest.json")).expect("moved away");
    std::fs::remove_dir(&made.folder).expect("moved away");
    let other = a_start(&root, "four", "another");
    assert_eq!(other.folder, made.folder);
    std::fs::write(made.folder.join("audio-0000.ogg"), "sound").expect("its sound");
    made.take_back();
    std::fs::remove_file(made.folder.join("audio-0000.ogg")).expect("without sound");
    made.take_back();
    assert!(made.folder.join("manifest.json").is_file());

    // And its own, once there is sound in it.
    let made = a_start(&root, "five", "5");
    // Nobody can make out what these are, so they may be sound.
    std::fs::write(made.folder.join("audio-0000.ogg.partial"), [7; 400]).expect("sound");
    made.take_back();
    assert!(made.folder.join("manifest.json").is_file());
}

/// A stop that was meant for one session stops no other that has come into its place.
#[test]
fn a_stop_is_for_the_session_it_was_meant_for() {
    let slot = run_slot_in(RecordingUiState::Recording, None);
    let (stop, mut stops) = tokio::sync::oneshot::channel();
    slot_lock(&slot).as_mut().expect("a run").stop_tx = Some(stop);
    let earlier = Arc::new(Mutex::new(RecordingStatusVm::idle()));
    stop_run(&slot, |run| Arc::ptr_eq(&run.status, &earlier));
    assert!(stops.try_recv().is_err());
    assert!(slot_lock(&slot).as_ref().expect("a run").stop_tx.is_some());
    stop_run(&slot, |_| true);
    assert!(stops.try_recv().is_ok());
}

/// The recorder's last word closes no session that has a file under its in-progress name:
/// the rule for a crash does, which takes that file in.
#[test]
fn a_last_word_does_not_close_a_session_with_an_open_file() {
    let place = tempfile::tempdir().expect("a place");
    let made = a_start(&place.path().join("rec"), "one", "1");
    let partial = made.folder.join("audio-0000.ogg.partial");
    std::fs::write(&partial, "OggS").expect("a partial");
    let manifest = SessionManifest::load(&made.folder).expect("a manifest");
    let mut sink = recording_sink_in(&place.path().join("sink"), None);
    sink.manifest = manifest;
    // Its recorder says that all is finished, and one file is not.
    for word in [
        RecordingEvent::PreflightStarted,
        RecordingEvent::CaptureStarted,
        RecordingEvent::Stopping,
        RecordingEvent::Finalized,
    ] {
        sink.handle(word);
    }
    assert_eq!(status_lock(&sink.status).state, RecordingUiState::Finalized);
    let status = || {
        SessionManifest::load(&made.folder)
            .expect("a manifest")
            .status
    };
    assert_eq!(status(), ManifestStatus::Recording);
    assert!(partial.is_file());
    use keeper_recordings::recording::{HeldSession, Unfinished, Writer};
    let held = HeldSession::open(&made.folder, Some("1"), &Writer::IsDone(None));
    assert_eq!(held.expect("free").finish(), Unfinished::Finished);
    assert_eq!(status(), ManifestStatus::Recovered);
}

/// A start holds the slot while its disk takes long, and the tray asks for it each second:
/// every time limit of the runtime is over in its time all the same, whichever of its
/// threads it was that asked.
#[test]
fn whoever_waits_for_the_slot_stops_no_clock() {
    use std::time::{Duration, Instant};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let slot = Arc::new(run_slot_in(RecordingUiState::Recording, None));
    for _ in 0..5 {
        let (held, holds) = std::sync::mpsc::channel();
        let start = Arc::clone(&slot);
        let start = std::thread::spawn(move || {
            let _guard = slot_lock(&start);
            held.send(()).expect("heard");
            std::thread::sleep(Duration::from_millis(1_500));
        });
        holds.recv().expect("held");
        for _ in 0..2 {
            let asks = Arc::clone(&slot);
            runtime.spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                drop(slot_lock(&asks));
            });
        }
        let (over, is_over) = std::sync::mpsc::channel();
        let began = Instant::now();
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            over.send(began.elapsed()).expect("heard");
        });
        let took = is_over.recv().expect("over");
        assert!(took < Duration::from_millis(1_000), "{took:?}");
        start.join().expect("over");
    }
}
