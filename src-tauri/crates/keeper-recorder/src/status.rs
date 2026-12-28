//! Pure recording status folding, disk-space guard execution, quit-finalize
//! polling, live-folder reservation, and capture-target mapping.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_core::platform::Platform;
use keeper_core::vm::{RecordingAlarmVm, RecordingStatusVm, RecordingTargetVm, RecordingUiState};
use keeper_recordings::recording::{
    ApplicationTarget, CaptureTarget, DiskGuardAction, RecordingEvent, RecordingSession,
    SessionState,
};

use crate::error::{epoch_ms_now, plain_lock, status_lock};

/// RAII reservation of one live session folder in
/// [`AppState::reserved_recording_folders`] (Story 17.3): taken in
/// `recording_start` BEFORE `SessionManifest::create` — so the folder is
/// reserved for the ENTIRE span it could be live, including the
/// create→`RecordingRun`-install window — and released by `Drop` on every exit
/// path: a `?` early-return after reserving, the driver task's end after any
/// terminal (the guard rides into the task), and the quit kill-timeout's
/// `abort()` (dropping the `run_session` future drops the guard). While
/// reserved, the orphan-recovery pass's `is_active` predicate reports the
/// folder live and skips it untouched.
#[derive(Debug)]
pub struct LiveFolderReservation {
    reserved: Arc<Mutex<HashSet<PathBuf>>>,
    folder: PathBuf,
    /// Whether THIS guard is the one holding the entry (see [`Self::reserve`]).
    pub owned: bool,
    /// The folders above it that the start made for it, from the root down: they go with
    /// it where the start is taken back.
    pub made_above: Vec<PathBuf>,
}

impl LiveFolderReservation {
    /// Insert `folder` into the reserved set and return the releasing guard.
    ///
    /// Only the guard that actually INSERTED releases the entry. Story 40.3's
    /// collision retry reserves each candidate before trying it, and a candidate
    /// that turns out to be taken is frequently a folder a still-live session
    /// already reserved — an unconditional `remove` on that guard's `Drop` would
    /// un-reserve someone else's live session, and the recovery pass would then
    /// rewrite its manifest to `recovered` while it is still recording.
    pub fn reserve(reserved: &Arc<Mutex<HashSet<PathBuf>>>, folder: PathBuf) -> Self {
        let owned = plain_lock(reserved).insert(folder.clone());
        Self {
            reserved: reserved.clone(),
            folder,
            owned,
            made_above: Vec::new(),
        }
    }

    /// Move this guard's claim from the folder it holds onto `folder`, under a
    /// single lock acquisition.
    ///
    /// Story 40.4's retitle renames the folder it claimed. The instant `rename`
    /// returns, the claim names a path the retitle no longer owns: a start that
    /// reoccupies the vacated name gets a non-owning guard (the entry is still
    /// here), and this guard's `Drop` then un-reserves that live session for the
    /// rest of its life. Taking the new claim and releasing the old one as one
    /// indivisible step is what keeps a claim held on either side of the rename
    /// with no window between them.
    pub fn repoint(&mut self, folder: PathBuf) {
        let owned = {
            let mut reserved = plain_lock(&self.reserved);
            let owned = reserved.insert(folder.clone());
            if self.owned {
                reserved.remove(&self.folder);
            }
            owned
        };
        self.folder = folder;
        self.owned = owned;
    }
}

impl Drop for LiveFolderReservation {
    fn drop(&mut self) {
        if self.owned {
            plain_lock(&self.reserved).remove(&self.folder);
        }
    }
}

/// Project a [`SessionState`] into the UI-facing [`RecordingUiState`] (Story 16.6).
pub fn recording_ui_state(state: SessionState) -> RecordingUiState {
    match state {
        SessionState::Idle => RecordingUiState::Idle,
        SessionState::Preflight => RecordingUiState::Preflight,
        // A paused session is a live one whose clock stands still
        // (`RecordingStatusVm::clock`): every surface that offers Stop, warns at a
        // quit or keeps the tray goes on doing so.
        SessionState::Recording | SessionState::Paused => RecordingUiState::Recording,
        SessionState::Rotating => RecordingUiState::Rotating,
        SessionState::Stopping => RecordingUiState::Stopping,
        SessionState::Finalized => RecordingUiState::Finalized,
        SessionState::Recovered => RecordingUiState::Recovered,
        SessionState::Failed => RecordingUiState::Failed,
    }
}

/// Fold one sidecar [`RecordingEvent`] through the platform-free machine into the
/// shared status snapshot, and fire the Story 18.4 loud-failure/warning native
/// notification **exactly on onset** — the driver sink's testable core
/// ([`RecordingSink`] adds the ledger, the sync seam and the manifest write).
///
/// Returns whether the machine accepted the event (`apply` succeeded); a rejected
/// event (e.g. a second `Failed` against an already-terminal machine) changes
/// nothing and notifies nothing — that terminal-state rejection IS the sink-side
/// half of the notify-once dedup.
///
/// Onset detection happens under the snapshot lock (compare-then-set): the
/// notification fires only when `error` transitions `None → Some`, and when `warning`
/// says something else than it said. One that is merely repeated never re-fires, unless
/// it says that the session is paused: nothing is recorded until somebody comes.
///
/// An alarm ([`alarm_of`](keeper_recordings::recording::alarm_of)) is told every time: its
/// recorder repeats it as often as a person has to hear it. What it changes of one that stands
/// is shown and not told. The `platform.notify` call itself runs
/// AFTER the lock is released — a slow/blocking notifier must never stall the
/// snapshot readers (tray tick, status poll, quit finalize).
pub fn fold_recording_event(
    machine: &mut RecordingSession,
    status: &Mutex<RecordingStatusVm>,
    platform: &dyn Platform,
    event: RecordingEvent,
) -> bool {
    let failure = match &event {
        RecordingEvent::Failed { message } => Some(message.clone()),
        _ => None,
    };
    // Story 19.4: a non-fatal warning (e.g. mic hot-unplug) is sticky on the
    // shared snapshot — last-write-wins message, never cleared back to `None`
    // mid-session, and NOT gated on `state == failed` (the session stays live;
    // the tray + banner render the warning beside the normal recording state).
    let warning = match &event {
        RecordingEvent::Warning { code, message } => Some((
            keeper_recordings::recording::alarm_of(code),
            message.clone(),
        )),
        _ => None,
    };
    let changed = match &event {
        RecordingEvent::WarningChanged {
            code,
            message,
            quiet,
        } => {
            keeper_recordings::recording::alarm_of(code).map(|kind| (kind, message.clone(), *quiet))
        }
        _ => None,
    };
    let ended = match &event {
        RecordingEvent::WarningEnded { message, .. } => Some(message.clone()),
        _ => None,
    };
    let started = matches!(event, RecordingEvent::CaptureStarted);
    let warned = machine.warning().map(str::to_owned);
    if machine.apply(event).is_err() {
        return false;
    }
    // Going on ends the warning that said why the session waited, and an alarm the one that
    // said the last alarm was over: the snapshot's goes with it, unless it is another one's
    // by now (the disk guard's).
    let settled = warned.filter(|_| machine.warning().is_none());
    // A session that waits for the person has to say so whatever it said before; one
    // that goes on says each thing once.
    let waits = machine.state() == SessionState::Paused;
    let (fault_onset, warning_onset) = {
        let mut snapshot = status_lock(status);
        snapshot.state = recording_ui_state(machine.state());
        snapshot.segments_closed = machine.segments_closed();
        if started && snapshot.started_at_epoch_ms.is_none() {
            snapshot.started_at_epoch_ms = Some(epoch_ms_now());
        }
        let fault_onset = failure.and_then(|message| {
            let onset = snapshot.error.is_none();
            snapshot.error = Some(message.clone());
            onset.then_some(message)
        });
        if settled.is_some() && snapshot.warning == settled {
            snapshot.warning = None;
        }
        let alarm = |snapshot: &mut RecordingStatusVm, kind, message, quiet| {
            let before = snapshot.alarm.take();
            snapshot.alarm = Some(RecordingAlarmVm {
                kind,
                message,
                since_epoch_ms: before.map_or_else(epoch_ms_now, |one| one.since_epoch_ms),
                quiet,
            });
        };
        let warning_onset = warning.and_then(|(kind, message)| {
            let onset = snapshot.warning.as_ref() != Some(&message) || waits;
            match kind {
                // It is said again, so its recorder has not heard that the person knows.
                Some(kind) => alarm(&mut snapshot, kind, message.clone(), false),
                None => snapshot.warning = Some(message.clone()),
            }
            (onset || kind.is_some()).then_some((kind, message))
        });
        if let Some((kind, message, quiet)) = changed {
            alarm(&mut snapshot, kind, message, quiet);
        }
        if ended.is_some() {
            snapshot.alarm = None;
            // Good news takes the place of no warning that still holds.
            if snapshot.warning.is_none() {
                snapshot.warning = ended;
            }
        }
        // Where nothing is recorded, nothing is lost.
        if waits || snapshot.state.is_terminal() {
            snapshot.alarm = None;
        }
        (fault_onset, warning_onset)
    };
    // The triad's native-notification leg (Story 18.4), outside the lock:
    // exactly once per fault onset and per warning, every time for an alarm. Bypasses
    // DND / per-Network mute inside the entry itself (see keeper-core::notify).
    if let Some(reason) = fault_onset {
        keeper_recordings::recording::notify_recording_fault(platform, &reason);
    }
    if let Some((alarm, message)) = warning_onset {
        if let Some(kind) = alarm {
            keeper_recordings::recording::notify_recording_alarm(platform, kind, &message);
        } else if waits {
            keeper_recordings::recording::notify_recording_paused(platform, &message);
        } else {
            keeper_recordings::recording::notify_recording_warning(platform, &message);
        }
    }
    true
}

/// The person knows of the alarm and goes on: the snapshot says so. Whether there was one.
pub fn quiet_recording_alarm(status: &Mutex<RecordingStatusVm>) -> bool {
    let mut snapshot = status_lock(status);
    let Some(alarm) = snapshot.alarm.as_mut() else {
        return false;
    };
    alarm.quiet = true;
    true
}

/// Surface a `run_session` **task failure** (spawn fault, non-zero exit,
/// unsupported) that did not already arrive as a terminal sidecar event: flip the
/// snapshot to an honest `Failed` + `error` and fire the Story 18.4 fault
/// notification on onset — the [`recording_start`] driver's fallback leg.
///
/// Guarded on not-already-terminal: a session the sink already settled
/// (`Finalized`/`Recovered`/`Failed`) is left untouched, so a fault that surfaced
/// through the event path never double-notifies here (the sink set `error` under
/// this same mutex; the guard + the `None → Some` onset rule make the pair fire
/// exactly once between them). The notify call runs after the lock is released.
pub fn fail_recording_snapshot(
    status: &Mutex<RecordingStatusVm>,
    platform: &dyn Platform,
    message: String,
) {
    tracing::error!(target: "keeper::recording", "recording failed: {message}");
    let fault_onset = {
        let mut snapshot = status_lock(status);
        if snapshot.state.is_live() || snapshot.state == RecordingUiState::Idle {
            snapshot.state = RecordingUiState::Failed;
            let onset = snapshot.error.is_none();
            snapshot.error = Some(message.clone());
            // No event says when this run ended, so its clock ends here.
            if let Some(clock) = snapshot.clock.as_mut() {
                if let Some(since) = clock.running_since_epoch_ms.take() {
                    clock.recorded_ms += epoch_ms_now().saturating_sub(since);
                }
                clock.can_pause = false;
            }
            onset.then_some(message)
        } else {
            None
        }
    };
    if let Some(reason) = fault_onset {
        keeper_recordings::recording::notify_recording_fault(platform, &reason);
    }
}

/// How often the live disk-space guard probes the destination volume while a
/// recording session is live (Story 18.5): ~1 Hz — the same cadence as the tray
/// tick, fast enough that a warn/stop lands within about a second of the
/// threshold crossing, slow enough that the `statvfs` probe is free.
pub const DISK_GUARD_POLL: Duration = Duration::from_secs(1);

/// Execute one planned disk-guard action against the shared status snapshot
/// (Story 18.5): the shell-side executor for [`plan_disk_guard_action`]'s
/// verdict. `Warn`/`Stop` set the sticky `warning` (last-write-wins, the 19.4
/// model — the tray ⚠ line and banner amber render it on their next tick/poll)
/// under the snapshot lock, then post exactly one native notification through
/// the 18.4 warning entry (bypasses DND / per-Network mute) AFTER the lock is
/// released — a slow notifier must never stall the snapshot readers. `Stop`
/// additionally fires `request_stop` — in production the idempotent
/// [`stop_active_recording`] trigger, so the session runs the normal graceful
/// finalize path (`Stopping` → `Finalized`, never a `Failed` fault).
///
/// Notify-once is owned by the caller's [`DiskGuardLatch`]: each distinct
/// action arrives here at most once per session, and `None` (healthy band,
/// latched repeat, or failed probe read as plenty) is a strict no-op. The stop
/// trigger is a closure so this executor unit-tests without an `AppState`.
pub fn apply_disk_guard_action(
    status: &Mutex<RecordingStatusVm>,
    platform: &dyn Platform,
    action: DiskGuardAction,
    request_stop: impl FnOnce(),
) {
    let (message, stop) = match action {
        DiskGuardAction::None => return,
        DiskGuardAction::Warn { message } => (message, false),
        DiskGuardAction::Stop { message } => (message, true),
    };
    {
        let mut snapshot = status_lock(status);
        snapshot.warning = Some(message.clone());
    }
    // Distinct notification copy per leg: the warning entry asserts "the
    // recording is still running" (true for a warn, a lie for the stop), so the
    // hard-floor stop uses the dedicated `notify_recording_stopped` entry.
    if stop {
        keeper_recordings::recording::notify_recording_stopped(platform, &message);
        request_stop();
    } else {
        keeper_recordings::recording::notify_recording_warning(platform, &message);
    }
}

/// Map a picker [`RecordingTargetVm`] into the session's manifest [`CaptureTarget`]
/// and the sidecar [`SessionParams`] video-target fields (Story 19.1). An
/// application target wins (records app-scoped; `display_id` unused); a display
/// target (or `None`) records the display (`None` = the main display, the
/// unchanged 16.6 path).
pub fn resolve_capture_target(
    target: Option<RecordingTargetVm>,
) -> (CaptureTarget, Option<u32>, Option<ApplicationTarget>, bool) {
    match target {
        Some(RecordingTargetVm::Application { pid, bundle_id }) => (
            CaptureTarget::application(bundle_id.clone(), pid),
            None,
            Some(ApplicationTarget { pid, bundle_id }),
            false,
        ),
        Some(RecordingTargetVm::Display { display_id }) => {
            (CaptureTarget::display(display_id), display_id, None, false)
        }
        // Story 21.3: no video target at all — the sidecar records
        // `audio-####.m4a` (system audio and/or mic) with no SCStream video.
        Some(RecordingTargetVm::AudioOnly) => (CaptureTarget::audio_only(), None, None, true),
        None => (CaptureTarget::display(None), None, None, false),
    }
}

/// How long a confirmed quit waits for the live recording session to reach a
/// terminal state before force-killing the sidecar (Story 18.2). An authored
/// default — product sign-off at phase release, not an architecture constant.
pub const QUIT_FINALIZE_TIMEOUT: Duration = Duration::from_secs(10);

/// Bounded wait for the aborted driver task to actually unwind after a
/// kill-timeout (Story 18.2, review patch). `JoinHandle::abort` only *schedules*
/// cancellation; the sidecar's SIGKILL isn't delivered until a worker polls and
/// drops the `run_session` future (`kill_on_drop`). Blocking on the handle makes
/// that drop — and the kill — happen before quit proceeds, closing the race
/// where the process exits and orphans `keeper-rec`. Bounded so a wedged unwind
/// can't itself hang quit; in practice the handle resolves in milliseconds.
pub const QUIT_KILL_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::error::recording_core_error_to_ipc;
    use crate::session::tests::reserved_set;
    use keeper_core::error::{CoreError, RecordingError};
    use keeper_core::vm::{NotifyTarget, RecordingAlarmKind};
    use keeper_recordings::recording::{
        evaluate_destination, plan_disk_guard_action, DiskGuardLatch, RECORDING_MIN_FREE_BYTES,
        RECORDING_WARN_FREE_BYTES,
    };
    use std::path::Path;

    #[test]
    fn resolve_capture_target_maps_each_kind() {
        // Story 19.1: an application target maps to an application manifest
        // CaptureTarget, no display id, and the sidecar ApplicationTarget.
        let (target, display_id, application, _audio_only) =
            resolve_capture_target(Some(RecordingTargetVm::Application {
                pid: 501,
                bundle_id: "com.apple.Safari".to_owned(),
            }));
        assert_eq!(
            target,
            CaptureTarget::application("com.apple.Safari".to_owned(), 501)
        );
        assert_eq!(display_id, None);
        assert_eq!(
            application,
            Some(ApplicationTarget {
                pid: 501,
                bundle_id: "com.apple.Safari".to_owned(),
            })
        );

        // A specific display maps to a display target carrying that id.
        let (target, display_id, application, _audio_only) =
            resolve_capture_target(Some(RecordingTargetVm::Display {
                display_id: Some(7),
            }));
        assert_eq!(target, CaptureTarget::display(Some(7)));
        assert_eq!(display_id, Some(7));
        assert_eq!(application, None);

        // No selection preserves the 16.6 main-display default.
        let (target, display_id, application, _audio_only) = resolve_capture_target(None);
        assert_eq!(target, CaptureTarget::display(None));
        assert_eq!(display_id, None);
        assert_eq!(application, None);
    }

    // --- Story 18.4: loud-failure triad (fold / fallback / acknowledge) -----

    /// A capturing [`Platform`] double recording every `(title, body)` posted
    /// through `notify`, so the triad's notification leg is assertable without
    /// an OS notifier (mirrors `keeper-core::notify`'s test double).
    pub(crate) struct CapturingPlatform {
        calls: Mutex<Vec<(String, String)>>,
    }

    impl CapturingPlatform {
        pub(crate) fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().expect("lock calls").clone()
        }
    }

    impl Platform for CapturingPlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(PathBuf::from("/tmp/keeper-ipc-test"))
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
                .expect("lock calls")
                .push((title.to_owned(), body.to_owned()));
            Ok(())
        }
        fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("sidecar unused in tests".to_owned()))
        }
        fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    /// A fresh live-fold harness: machine + shared snapshot, driven to the
    /// `Recording` state through the real `fold_recording_event` path.
    fn live_fold_harness(
        platform: &CapturingPlatform,
    ) -> (RecordingSession, Mutex<RecordingStatusVm>) {
        let mut machine = RecordingSession::new();
        let status = Mutex::new({
            let mut snapshot = RecordingStatusVm::idle();
            snapshot.state = RecordingUiState::Preflight;
            snapshot
        });
        assert!(fold_recording_event(
            &mut machine,
            &status,
            platform,
            RecordingEvent::PreflightStarted,
        ));
        assert!(fold_recording_event(
            &mut machine,
            &status,
            platform,
            RecordingEvent::CaptureStarted,
        ));
        assert!(platform.calls().is_empty(), "no notification while healthy");
        (machine, status)
    }

    /// Story 18.4 induced-fault legs (recorder-kill / writer-stall /
    /// device-loss): each synthetic sidecar `error` event drives the machine to
    /// terminal `Failed`, sets the honest `error` on the snapshot, and fires the
    /// fault notification exactly once — the automatable half of the triad (the
    /// tray/banner legs render this same snapshot; see tray/banner tests).
    #[test]
    fn induced_fault_legs_fail_the_snapshot_and_notify_once() {
        for reason in [
            "keeper-rec exited unexpectedly",       // recorder-kill
            "writer stalled — no samples appended", // writer-stall
            "capture device lost",                  // device-loss
        ] {
            let platform = CapturingPlatform::new();
            let (mut machine, status) = live_fold_harness(&platform);
            assert!(fold_recording_event(
                &mut machine,
                &status,
                &platform,
                RecordingEvent::Failed {
                    message: reason.to_owned(),
                },
            ));
            let snapshot = status_lock(&status).clone();
            assert_eq!(snapshot.state, RecordingUiState::Failed, "{reason}");
            assert_eq!(snapshot.error.as_deref(), Some(reason), "{reason}");
            let calls = platform.calls();
            assert_eq!(calls.len(), 1, "exactly one notification for {reason}");
            assert_eq!(calls[0].0, "Recording failed");
            assert!(calls[0].1.contains(reason), "body names the reason");
        }
    }

    /// A second `Failed` event against the already-terminal machine is rejected
    /// by `apply` — the snapshot keeps the first honest message and NO second
    /// notification fires (the sink half of the notify-once dedup).
    #[test]
    fn second_failed_event_neither_overwrites_nor_renotifies() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Failed {
                message: "keeper-rec exited unexpectedly".to_owned(),
            },
        ));
        assert!(!fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Failed {
                message: "a different, later message".to_owned(),
            },
        ));
        let snapshot = status_lock(&status).clone();
        assert_eq!(snapshot.state, RecordingUiState::Failed);
        assert_eq!(
            snapshot.error.as_deref(),
            Some("keeper-rec exited unexpectedly")
        );
        assert_eq!(platform.calls().len(), 1, "no double notification");
    }

    /// Warning onset (Story 19.4 leg closed by 18.4): each thing said notifies once. A
    /// repeat never re-fires, and what comes after it is news: that the fallback found no
    /// microphone either was once told by a line in the window alone.
    #[test]
    fn a_warning_notifies_once_and_the_next_one_too() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Warning {
                code: "micLost".to_owned(),
                message: "microphone disconnected — using system default input".to_owned(),
            },
        ));
        {
            let snapshot = status_lock(&status);
            assert_eq!(snapshot.state, RecordingUiState::Recording, "still live");
            assert_eq!(
                snapshot.warning.as_deref(),
                Some("microphone disconnected — using system default input")
            );
        }
        let calls = platform.calls();
        assert_eq!(calls.len(), 1, "one notification on warning onset");
        assert_eq!(calls[0].0, "Recording warning");

        let lost = |message: &str| RecordingEvent::Warning {
            code: "micLost".to_owned(),
            message: message.to_owned(),
        };
        let said = lost("microphone disconnected — using system default input");
        assert!(fold_recording_event(&mut machine, &status, &platform, said));
        assert_eq!(platform.calls().len(), 1, "a repeat never re-fires");

        // A later warning updates the sticky message (last-write-wins), and is told.
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Warning {
                code: "micLost".to_owned(),
                message: "microphone disconnected — no microphone input".to_owned(),
            },
        ));
        assert_eq!(
            status_lock(&status).warning.as_deref(),
            Some("microphone disconnected — no microphone input")
        );
        assert_eq!(platform.calls().len(), 2, "another warning is told");
    }

    fn silent(code: &str) -> RecordingEvent {
        RecordingEvent::Warning {
            code: code.to_owned(),
            message: "“Mic” sends no sound".to_owned(),
        }
    }

    /// A silent microphone is told each time its recorder says it, although it says the
    /// same: the person did not hear it the first time. Until they say that they know, or
    /// the sound is back.
    #[test]
    fn an_alarm_is_told_each_time_and_ends_with_the_sound() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        let mut fold = |event| fold_recording_event(&mut machine, &status, &platform, event);
        // Another warning before it hides nothing.
        assert!(fold(RecordingEvent::Warning {
            code: "micStalled".to_owned(),
            message: "microphone stopped sending sound — using system default input".to_owned(),
        }));
        assert!(!quiet_recording_alarm(&status), "there is none yet");
        for times in 1..=3 {
            assert!(fold(silent("micSilent")));
            let snapshot = status_lock(&status).clone();
            let alarm = snapshot.alarm.expect("an alarm");
            assert_eq!(alarm.kind, RecordingAlarmKind::MicSilent);
            assert!(!alarm.quiet);
            assert_eq!(alarm.message, "“Mic” sends no sound");
            // Each keeps its own sentence.
            assert!(snapshot
                .warning
                .is_some_and(|said| said.starts_with("microphone stopped")));
            assert_eq!(platform.calls().len(), 1 + times);
        }
        assert_eq!(platform.calls()[1].0, "Your voice is not being recorded");

        let since = |status: &Mutex<RecordingStatusVm>| {
            let alarm = status_lock(status).alarm.clone();
            alarm.map(|alarm| (alarm.since_epoch_ms, alarm.quiet))
        };
        let (began, _) = since(&status).expect("an alarm");
        assert!(quiet_recording_alarm(&status));
        assert_eq!(since(&status), Some((began, true)));

        // Now the computer is silent as well. It is one loss, and worse than they knew.
        assert!(fold(silent("nothingHeard")));
        let alarm = status_lock(&status).alarm.clone().expect("an alarm");
        assert_eq!(alarm.kind, RecordingAlarmKind::NothingHeard);
        assert_eq!((alarm.since_epoch_ms, alarm.quiet), (began, false));
        assert_eq!(platform.calls()[4].0, "No sound is being recorded");

        // The computer plays again, and the person knows: that is shown, and calls nobody.
        // Its recorder says so too where the press and a repeat crossed.
        for quiet in [false, true] {
            assert!(fold(RecordingEvent::WarningChanged {
                code: "micSilent".to_owned(),
                message: "“Mic” sends no sound, your voice is missing".to_owned(),
                quiet,
            }));
            let snapshot = status_lock(&status).clone();
            let alarm = snapshot.alarm.expect("an alarm");
            assert_eq!(alarm.kind, RecordingAlarmKind::MicSilent);
            assert_eq!((alarm.since_epoch_ms, alarm.quiet), (began, quiet));
            assert!(alarm.message.ends_with("your voice is missing"));
        }
        assert_eq!(platform.calls().len(), 5);

        assert!(fold(RecordingEvent::WarningEnded {
            code: "micSilent".to_owned(),
            message: "“Mic” sends sound again".to_owned(),
        }));
        let snapshot = status_lock(&status).clone();
        assert_eq!(snapshot.alarm, None);
        assert!(snapshot
            .warning
            .is_some_and(|said| said.starts_with("microphone stopped")));
        assert_eq!(platform.calls().len(), 5, "good news interrupts nobody");
    }

    /// That the sound is back is said where nothing else is, until it is lost again. The
    /// guard over the disk writes into the snapshot alone, and says its warning once.
    #[test]
    fn good_news_takes_the_place_of_no_warning_that_holds() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        let mut fold = |event| fold_recording_event(&mut machine, &status, &platform, event);
        let back = || RecordingEvent::WarningEnded {
            code: "micSilent".to_owned(),
            message: "“Mic” sends sound again".to_owned(),
        };
        let warning = || status_lock(&status).warning.clone();
        for _ in 0..2 {
            assert!(fold(silent("micSilent")));
            assert_eq!(warning(), None);
            assert!(fold(back()));
            assert_eq!(warning().as_deref(), Some("“Mic” sends sound again"));
        }
        status_lock(&status).warning = Some("Low disk space".to_owned());
        for event in [silent("micSilent"), back(), silent("micSilent"), back()] {
            assert!(fold(event));
            assert_eq!(warning().as_deref(), Some("Low disk space"));
        }
        let computer = "The computer's sound cannot be recorded";
        assert!(fold(RecordingEvent::Warning {
            code: "computerLost".to_owned(),
            message: computer.to_owned(),
        }));
        for event in [silent("micSilent"), back(), silent("micSilent")] {
            assert!(fold(event));
            assert_eq!(warning().as_deref(), Some(computer));
        }
    }

    /// No alarm outlives what it is about.
    #[test]
    fn a_recording_that_waits_or_is_over_has_no_alarm() {
        for ending in [
            RecordingEvent::Paused,
            RecordingEvent::Failed {
                message: "gone".to_owned(),
            },
        ] {
            let platform = CapturingPlatform::new();
            let (mut machine, status) = live_fold_harness(&platform);
            for event in [silent("micSilent"), ending] {
                assert!(fold_recording_event(
                    &mut machine,
                    &status,
                    &platform,
                    event
                ));
            }
            let snapshot = status_lock(&status).clone();
            assert_eq!(snapshot.alarm, None);
            assert_eq!(snapshot.warning, None, "nor does its sentence stay behind");
        }
    }

    /// A warning then a fault fire one notification EACH (independent onsets) —
    /// and the sticky warning survives on the failed snapshot.
    #[test]
    fn warning_then_fault_notify_independently() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Warning {
                code: "micLost".to_owned(),
                message: "microphone disconnected".to_owned(),
            },
        ));
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Failed {
                message: "capture device lost".to_owned(),
            },
        ));
        let snapshot = status_lock(&status).clone();
        assert_eq!(snapshot.state, RecordingUiState::Failed);
        assert_eq!(snapshot.error.as_deref(), Some("capture device lost"));
        assert_eq!(snapshot.warning.as_deref(), Some("microphone disconnected"));
        let calls = platform.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "Recording warning");
        assert_eq!(calls[1].0, "Recording failed");
    }

    /// The run_session-Err fallback (`fail_recording_snapshot`): a live snapshot
    /// flips to `Failed` + `error` with exactly one notification.
    #[test]
    fn run_error_fallback_fails_live_snapshot_and_notifies_once() {
        let platform = CapturingPlatform::new();
        let status = {
            let mut snapshot = RecordingStatusVm::idle();
            snapshot.state = RecordingUiState::Recording;
            Mutex::new(snapshot)
        };
        fail_recording_snapshot(&status, &platform, "keeper-rec could not spawn".to_owned());
        let snapshot = status_lock(&status).clone();
        assert_eq!(snapshot.state, RecordingUiState::Failed);
        assert_eq!(
            snapshot.error.as_deref(),
            Some("keeper-rec could not spawn")
        );
        assert_eq!(platform.calls().len(), 1);
    }

    /// The fallback is guarded on not-already-terminal: after the sink already
    /// settled the session (event-path `Failed`, notification fired), the
    /// fallback leaves the snapshot untouched and never double-notifies — the
    /// fault-via-both-paths dedup of the I/O matrix.
    #[test]
    fn run_error_fallback_never_double_notifies_after_sink_failure() {
        let platform = CapturingPlatform::new();
        let (mut machine, status) = live_fold_harness(&platform);
        assert!(fold_recording_event(
            &mut machine,
            &status,
            &platform,
            RecordingEvent::Failed {
                message: "keeper-rec exited unexpectedly".to_owned(),
            },
        ));
        fail_recording_snapshot(
            &status,
            &platform,
            "keeper-rec exited with a non-zero status".to_owned(),
        );
        let snapshot = status_lock(&status).clone();
        assert_eq!(
            snapshot.error.as_deref(),
            Some("keeper-rec exited unexpectedly"),
            "the event-path message is kept"
        );
        assert_eq!(platform.calls().len(), 1, "one notification total");

        // A clean terminal (`Finalized`) is equally protected from the fallback.
        let finalized = {
            let mut snapshot = RecordingStatusVm::idle();
            snapshot.state = RecordingUiState::Finalized;
            Mutex::new(snapshot)
        };
        fail_recording_snapshot(&finalized, &platform, "late task error".to_owned());
        let snapshot = status_lock(&finalized).clone();
        assert_eq!(snapshot.state, RecordingUiState::Finalized);
        assert_eq!(snapshot.error, None);
        assert_eq!(platform.calls().len(), 1, "still one notification total");
    }

    // --- Story 18.5: live disk-space guard (executor + pre-start gate) ------

    /// One simulated guard tick at the authored thresholds: plan from the
    /// injected `free_bytes` (never a real disk fill), then execute against the
    /// snapshot exactly as the ~1 Hz guard task does — counting stop requests.
    fn disk_guard_tick(
        free_bytes: u64,
        latch: &mut DiskGuardLatch,
        status: &Mutex<RecordingStatusVm>,
        platform: &CapturingPlatform,
        stop_requests: &std::cell::Cell<u32>,
    ) {
        let action = plan_disk_guard_action(
            free_bytes,
            RECORDING_WARN_FREE_BYTES,
            RECORDING_MIN_FREE_BYTES,
            latch,
        );
        apply_disk_guard_action(status, platform, action, || {
            stop_requests.set(stop_requests.get() + 1);
        });
    }

    /// A live `Recording` snapshot for the guard-executor tests.
    fn recording_status() -> Mutex<RecordingStatusVm> {
        let mut snapshot = RecordingStatusVm::idle();
        snapshot.state = RecordingUiState::Recording;
        Mutex::new(snapshot)
    }

    /// Story 18.5 warn leg: a warn-band tick sets the sticky `warning` (the
    /// tray ⚠ line and banner amber render it) and posts exactly one
    /// notification; a second tick still in the warn band re-notifies nothing
    /// and never requests a stop — recording continues.
    #[test]
    fn disk_guard_warn_sets_sticky_warning_and_notifies_once() {
        let platform = CapturingPlatform::new();
        let status = recording_status();
        let stops = std::cell::Cell::new(0u32);
        let mut latch = DiskGuardLatch::default();

        disk_guard_tick(
            RECORDING_WARN_FREE_BYTES - 1,
            &mut latch,
            &status,
            &platform,
            &stops,
        );
        {
            let snapshot = status_lock(&status);
            assert_eq!(snapshot.state, RecordingUiState::Recording, "still live");
            let warning = snapshot.warning.as_deref().expect("sticky warning set");
            assert!(warning.starts_with("Low disk space — "), "{warning}");
            assert!(warning.ends_with(" free"), "{warning}");
        }
        let calls = platform.calls();
        assert_eq!(calls.len(), 1, "one notification on warn onset");
        assert_eq!(calls[0].0, "Recording warning");
        assert!(calls[0].1.contains("Low disk space"), "{}", calls[0].1);
        assert_eq!(stops.get(), 0, "a warn never stops the recording");

        // Warn-sticky: the same band next tick plans `None` — no re-notify.
        disk_guard_tick(
            RECORDING_WARN_FREE_BYTES - 2,
            &mut latch,
            &status,
            &platform,
            &stops,
        );
        assert_eq!(platform.calls().len(), 1, "sticky warn never re-fires");
        assert_eq!(stops.get(), 0);
    }

    /// Story 18.5 hard-floor leg: after a warn already fired, the floor
    /// crossing still notifies (two distinct events), sets the stop reason as
    /// the sticky warning, and requests the graceful stop exactly once — later
    /// floor-band ticks re-issue nothing.
    #[test]
    fn disk_guard_stop_after_warn_notifies_and_requests_stop_once() {
        let platform = CapturingPlatform::new();
        let status = recording_status();
        let stops = std::cell::Cell::new(0u32);
        let mut latch = DiskGuardLatch::default();

        disk_guard_tick(
            RECORDING_WARN_FREE_BYTES - 1,
            &mut latch,
            &status,
            &platform,
            &stops,
        );
        disk_guard_tick(
            RECORDING_MIN_FREE_BYTES - 1,
            &mut latch,
            &status,
            &platform,
            &stops,
        );
        assert_eq!(
            status_lock(&status).warning.as_deref(),
            Some("Recording stopped — low disk"),
            "the stop reason rides the sticky warning (last-write-wins)"
        );
        let calls = platform.calls();
        assert_eq!(calls.len(), 2, "warn onset + stop: one notification EACH");
        // The warn leg is the "still running" warning entry...
        assert_eq!(calls[0].0, "Recording warning");
        assert!(calls[0].1.contains("the recording is still running"));
        // ...but the stop leg uses the dedicated stopped entry: correct title,
        // and NEVER the self-contradicting "still running" suffix (F1).
        assert_eq!(calls[1].0, "Recording stopped");
        assert_eq!(calls[1].1, "Recording stopped — low disk");
        assert!(
            !calls[1].1.contains("still running"),
            "a stop notification must never claim the recording is still running"
        );
        assert_eq!(stops.get(), 1, "exactly one graceful stop request");

        // Post-stop: the guard never re-issues the stop nor re-notifies.
        disk_guard_tick(0, &mut latch, &status, &platform, &stops);
        assert_eq!(platform.calls().len(), 2);
        assert_eq!(stops.get(), 1, "the stop is never re-issued");
    }

    /// Story 18.5 sudden drop: plunging from healthy straight below the floor
    /// in one tick emits the Stop only (the warn is skipped) — one
    /// notification, one stop request.
    #[test]
    fn disk_guard_sudden_drop_stops_without_a_warn() {
        let platform = CapturingPlatform::new();
        let status = recording_status();
        let stops = std::cell::Cell::new(0u32);
        let mut latch = DiskGuardLatch::default();

        disk_guard_tick(u64::MAX, &mut latch, &status, &platform, &stops);
        disk_guard_tick(
            RECORDING_MIN_FREE_BYTES - 1,
            &mut latch,
            &status,
            &platform,
            &stops,
        );
        let calls = platform.calls();
        assert_eq!(
            calls.len(),
            1,
            "stop only — the warn is skipped, not queued"
        );
        assert_eq!(calls[0].0, "Recording stopped");
        assert_eq!(calls[0].1, "Recording stopped — low disk");
        assert!(
            !calls[0].1.contains("still running"),
            "a stop notification must never claim the recording is still running"
        );
        assert_eq!(stops.get(), 1);
    }

    /// Story 18.5 fail-open: a failed probe is reported as `u64::MAX` (plenty)
    /// — the tick is a strict no-op: no warning, no notification, no stop.
    #[test]
    fn disk_guard_failed_probe_is_a_noop() {
        let platform = CapturingPlatform::new();
        let status = recording_status();
        let stops = std::cell::Cell::new(0u32);
        let mut latch = DiskGuardLatch::default();

        disk_guard_tick(u64::MAX, &mut latch, &status, &platform, &stops);
        assert_eq!(
            status_lock(&status).warning,
            None,
            "no warning on fail-open"
        );
        assert!(platform.calls().is_empty(), "no notification on fail-open");
        assert_eq!(stops.get(), 0, "no stop on fail-open");
    }

    /// Story 18.5 pre-start gate: the exact decision + error mapping
    /// `recording_start` runs rejects a Start when the probed free space is
    /// below the hard floor — with the actionable free-space reason, before
    /// any capture begins (retriable: free space and press Start again).
    #[test]
    fn pre_start_gate_rejects_simulated_low_free_space() {
        let reason = evaluate_destination(
            true,
            true,
            RECORDING_MIN_FREE_BYTES - 1,
            RECORDING_MIN_FREE_BYTES,
        )
        .expect_err("below the floor must reject the Start");
        let error =
            recording_core_error_to_ipc(CoreError::Recording(RecordingError::DestinationInvalid {
                reason,
            }));
        assert!(
            error.message.contains("not enough free space"),
            "names the free-space reason: {}",
            error.message
        );
        assert!(error.retriable, "the user can free space and retry");
    }

    /// Story 40.4: a claim that stays on the vacated source would un-reserve a
    /// start that reoccupies the name the moment the retitle's guard drops.
    #[test]
    fn a_repointed_claim_releases_the_path_it_left() {
        let reserved = reserved_set();
        let source = PathBuf::from("/tmp/keeper-claim/source");
        let destination = PathBuf::from("/tmp/keeper-claim/destination");
        let mut claim = LiveFolderReservation::reserve(&reserved, source.clone());
        assert!(claim.owned);
        claim.repoint(destination.clone());
        assert!(
            claim.owned,
            "the destination was free, so this guard owns it"
        );
        assert!(
            !plain_lock(&reserved).contains(&source),
            "the vacated source is still reserved"
        );
        assert!(
            plain_lock(&reserved).contains(&destination),
            "the destination the session moved to is not reserved"
        );
        drop(claim);
        assert!(
            plain_lock(&reserved).is_empty(),
            "dropping the repointed guard must release the destination, not the source"
        );

        // A guard that never owned its entry still must not remove someone
        // else's on the way past — repointing only ever releases what it held.
        let held = LiveFolderReservation::reserve(&reserved, source.clone());
        let mut borrowed = LiveFolderReservation::reserve(&reserved, source.clone());
        assert!(!borrowed.owned);
        borrowed.repoint(destination.clone());
        assert!(
            plain_lock(&reserved).contains(&source),
            "repointing a non-owning guard un-reserved the holder's folder"
        );
        drop(borrowed);
        drop(held);
        assert!(plain_lock(&reserved).is_empty());
    }
}
