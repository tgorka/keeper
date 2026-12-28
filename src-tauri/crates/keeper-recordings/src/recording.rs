//! The platform-free recording session heart (Story 16.2, Epic 16, AD-33).
//!
//! Owns the screen-recording session state machine
//! `idle → preflight → recording ⇄ rotating | paused → stopping → finalized |
//! recovered | failed`, the clock of what is recorded without the pauses
//! ([`RecordingClock`]), a tolerant NDJSON event parser, the [`Recorder`] port that
//! sits beside [`keeper_core::platform::Platform`], and the [`drive_session`] orchestrator.
//!
//! **Platform-free invariant (load-bearing).** Nothing here touches the Tauri shell,
//! an Apple framework, the Objective-C runtime, a child process, or a `keeper-rec`
//! process handle — the shell port
//! ([`keeper_core::platform`]'s sibling `keeper/src/recorder.rs`, `#[cfg(desktop)]`)
//! spawns `keeper-rec` and parses its stdout NDJSON, then feeds the resulting
//! [`RecordingEvent`]s in here. The [`RecordingSession`] NEVER holds a process
//! handle; it advances only on events the port reports. A unit-test source guard
//! (`tests::dependency_firewall_holds`) enforces the token ban, mirroring
//! `signals::tests::presence_is_withheld_everywhere`.
//!
//! **Port mirrors `bridges::bbctl::BbctlRunner`.** [`Recorder`] is a native
//! `async fn` trait dispatched **statically** (`impl Future + Send`, no `async-trait`,
//! no trait object). `is_available()` returns `false` (never an error) when the
//! sidecar can't be resolved.

mod held;
#[cfg(all(test, unix))]
mod held_tests;
pub mod outside;
pub mod path_template;
pub mod removal;

pub use held::{
    finish_unfinished_session, is_plain, session_is_over, Asked, HeldSession, Locks, Writer,
};

use std::future::Future;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use keeper_core::error::{format_gb, CoreError, DestinationRejection, RecordingError};
use keeper_core::vm::{
    RecordingCapabilitiesVm, RecordingPermissionVm, RecordingSourcesVm, ScreenRecordingAccess,
    TccPermission,
};

pub use keeper_core::error::SessionState;

/// A sidecar-reported fact that drives a [`RecordingSession`] transition (Story 16.2).
///
/// These are the events the [`Recorder`] port parses out of `keeper-rec`'s stdout
/// NDJSON (via [`parse_event`]) and feeds into the machine — host intent
/// (start/stop) becomes a command the sidecar acts on and then *reports back* as one
/// of these, so the core needs no process handle or command side-channel.
// (No `Eq`: the Story 17.4 `pts_start`/`pts_end` bounds are `f64` seconds.)
#[derive(Debug, Clone, PartialEq)]
pub enum RecordingEvent {
    /// The sidecar started its pre-flight (`Idle → Preflight`).
    PreflightStarted,
    /// Capture started (`Preflight → Recording`, `Rotating → Recording`, or
    /// `Paused → Recording` when the person goes on).
    CaptureStarted,
    /// A segment rotation started (`Recording → Rotating`).
    SegmentRotating,
    /// Capture is paused (`Recording → Paused`). Reported after the
    /// [`RecordingEvent::SegmentClosed`] of what was being recorded, so a paused
    /// session has everything on disk already.
    Paused,
    /// A segment finished closing. Legal only while `Recording`/`Rotating`; it bumps
    /// the session's segment counter and does NOT change state.
    ///
    /// Story 17.1 enriched the sidecar's `segmentClosed` line with the closed
    /// file's `path`/`bytes`/`track`; Story 17.2 carries them here (best-effort —
    /// absent or mistyped extras parse as `None`, never a dropped event) so the
    /// shell's segment ledger needs no second parse path.
    SegmentClosed {
        /// The zero-based index of the segment that just closed.
        index: u32,
        /// The absolute path of the closed segment file, when the sidecar
        /// reported it (Story 17.1's enriched shape).
        path: Option<String>,
        /// The closed segment's size in bytes, when reported. Informational —
        /// the terminal manifest reconcile always re-reads the authoritative
        /// size from disk.
        bytes: Option<u64>,
        /// The track the segment belongs to (`"screen"` in Epic 17), when
        /// reported.
        track: Option<String>,
        /// The segment's first appended video sample's PTS in **original
        /// capture-clock seconds** (Story 17.4, NFR-22), when reported. The
        /// muxer rebases every segment file's own timeline to 0, so this
        /// host-clock bound exists only at capture time — the manifest
        /// persists it for the gapless-concat gate.
        pts_start: Option<f64>,
        /// The segment's last appended video sample's PTS in original
        /// capture-clock seconds, when reported.
        pts_end: Option<f64>,
    },
    /// A non-fatal, sticky session warning (Story 19.4) — e.g. a microphone
    /// unplugged mid-recording (`code: "micLost"`). Legal only while the
    /// session is live (`Recording`/`Rotating`/`Paused`/`Stopping`); like
    /// [`RecordingEvent::SegmentClosed`] it updates a session field (the
    /// sticky warning message) and NEVER changes [`SessionState`] — a
    /// mic-only fault must not take the terminal `Failed` path.
    Warning {
        /// A stable, machine-readable warning code (e.g. `"micLost"`).
        code: String,
        /// A non-secret, human-readable description of the warning (never a
        /// path, token, or media bytes).
        message: String,
    },
    /// An alarm ([`alarm_of`]) goes on, and what is shown of it changes: the computer plays
    /// after all, or the person knows. Nobody is called for it, as a warning would do.
    WarningChanged {
        code: String,
        message: String,
        /// The person knows, as the recorder has it.
        quiet: bool,
    },
    /// What a [`RecordingEvent::Warning`] of this code said is over: the microphone sends
    /// sound again. Legal where a warning is, and as little a change of state.
    WarningEnded {
        /// The code of the warning that is over.
        code: String,
        /// What stands in its place where no other warning does, until there is another alarm.
        message: String,
    },
    /// For how many seconds of the session so far the microphone sent nothing, those that
    /// nobody was told of included. The last one said is what the manifest keeps.
    SilentSoFar { seconds: f64 },
    /// A stop was requested / begun (`Recording`, `Rotating` or `Paused` → `Stopping`).
    Stopping,
    /// The recording finalized cleanly (`Stopping → Finalized`) — terminal.
    Finalized,
    /// A partial recording was salvaged (`Stopping → Recovered`) — terminal.
    Recovered,
    /// The session failed (from any non-terminal state → `Failed`) — terminal.
    Failed {
        /// A non-secret description of the failure (never a path, token, or media
        /// bytes).
        message: String,
    },
}

/// The platform-free recording session state machine (Story 16.2, AD-33).
///
/// Holds only the current [`SessionState`] and a segment counter — **never** a
/// `keeper-rec` process handle. It advances solely through [`RecordingSession::apply`]
/// on events the [`Recorder`] port feeds in.
#[derive(Debug, Clone)]
pub struct RecordingSession {
    state: SessionState,
    segments_closed: u32,
    /// The sticky, non-fatal session warning (Story 19.4): set by
    /// [`RecordingEvent::Warning`] (last-write-wins message) and never cleared
    /// for the session's lifetime — a fresh session starts clean — but for one that
    /// says why the session is paused, which goes when it goes on.
    warning: Option<String>,
    /// What takes [`Self::warning`] away before the session is over.
    warning_until: Until,
}

/// What a warning lasts to. Most stand to the end of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Until {
    End,
    /// It was raised while the session was paused, and goes as that goes on.
    GoesOn,
    /// It says that the microphone is heard again, and goes with the next alarm.
    Alarm,
}

impl RecordingSession {
    /// A fresh session in [`SessionState::Idle`] with no segments closed and
    /// no warning raised.
    pub fn new() -> Self {
        Self {
            state: SessionState::Idle,
            segments_closed: 0,
            warning: None,
            warning_until: Until::End,
        }
    }

    /// The current session state.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// The number of segments that have closed so far (bumped by
    /// [`RecordingEvent::SegmentClosed`]).
    pub fn segments_closed(&self) -> u32 {
        self.segments_closed
    }

    /// The sticky, non-fatal session warning (Story 19.4), or `None` when the
    /// session never warned. Last-write-wins; never cleared for the session's
    /// lifetime (a fresh session starts clean via [`RecordingSession::new`]), but for
    /// one raised while it was paused: "the recording is paused" is over once capture
    /// starts again.
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Apply a sidecar-reported [`RecordingEvent`], advancing the machine per the
    /// transition table, or rejecting an illegal transition with
    /// [`RecordingError::IllegalTransition`] (state left unchanged).
    ///
    /// Transition table (terminals: `Finalized`, `Recovered`, `Failed`):
    ///
    /// ```text
    /// Idle      → Preflight
    /// Preflight → Recording | Failed
    /// Recording → Rotating | Paused | Stopping | Failed
    /// Rotating  → Recording | Stopping | Failed
    /// Paused    → Recording | Stopping | Failed
    /// Stopping  → Finalized | Recovered | Failed
    /// ```
    ///
    /// [`RecordingEvent::SegmentClosed`] is legal only in `Recording`/`Rotating`
    /// (bumps the counter, no state change), and [`RecordingEvent::Warning`]
    /// only in `Recording`/`Rotating`/`Paused`/`Stopping` (sets the sticky
    /// warning, no state change — Story 19.4). Anything else →
    /// [`RecordingError::IllegalTransition`].
    pub fn apply(&mut self, event: RecordingEvent) -> Result<(), RecordingError> {
        use RecordingEvent as E;
        use SessionState as S;

        // A `Failed` event is legal from any non-terminal state — the sidecar can
        // report a failure at any point before a terminal is reached.
        if let E::Failed { .. } = event {
            return match self.state {
                S::Finalized | S::Recovered | S::Failed => Err(self.illegal(&event)),
                _ => {
                    self.state = S::Failed;
                    Ok(())
                }
            };
        }

        // `SegmentClosed` is legal only while capturing/rotating; it bumps the
        // counter and never changes state.
        if let E::SegmentClosed { .. } = event {
            return match self.state {
                S::Recording | S::Rotating => {
                    self.segments_closed = self.segments_closed.saturating_add(1);
                    Ok(())
                }
                _ => Err(self.illegal(&event)),
            };
        }

        // A `Warning` is non-fatal and sticky (Story 19.4): legal only while
        // the session is live (`Recording`/`Rotating`/`Paused`/`Stopping` — a
        // microphone lost with no other one here pauses the session, and says
        // why), it records
        // the message (last-write-wins) and NEVER changes state — the
        // `SegmentClosed` precedent. In a terminal (or not-yet-live) state it
        // is rejected like any other misplaced event; the shell's sink drops
        // the rejection best-effort, so a late warning never resurrects a
        // settled session.
        //
        // An alarm is not kept here: it goes as its reason goes, and whoever shows it keeps
        // its sentence beside this one (`RecordingAlarmVm`), so that neither hides the other.
        if let E::Warning { .. }
        | E::WarningChanged { .. }
        | E::WarningEnded { .. }
        | E::SilentSoFar { .. } = &event
        {
            if !matches!(
                self.state,
                S::Recording | S::Rotating | S::Paused | S::Stopping
            ) {
                return Err(self.illegal(&event));
            }
            let (warning, until) = match &event {
                // Good news takes the place of no warning that still holds.
                E::WarningEnded { message, .. }
                    if self.warning.is_none() || self.warning_until == Until::Alarm =>
                {
                    (Some(message.clone()), Until::Alarm)
                }
                E::Warning { code, message } if alarm_of(code).is_none() => {
                    let until = match self.state {
                        S::Paused => Until::GoesOn,
                        _ => Until::End,
                    };
                    (Some(message.clone()), until)
                }
                E::Warning { .. } | E::WarningChanged { .. }
                    if self.warning_until == Until::Alarm =>
                {
                    (None, Until::End)
                }
                _ => return Ok(()),
            };
            self.warning = warning;
            self.warning_until = until;
            return Ok(());
        }

        let next = match (self.state, &event) {
            (S::Idle, E::PreflightStarted) => S::Preflight,
            (S::Preflight, E::CaptureStarted) => S::Recording,
            (S::Recording, E::SegmentRotating) => S::Rotating,
            (S::Recording, E::Paused) => S::Paused,
            (S::Recording, E::Stopping) => S::Stopping,
            (S::Paused, E::CaptureStarted) => S::Recording,
            (S::Paused, E::Stopping) => S::Stopping,
            (S::Rotating, E::CaptureStarted) => S::Recording,
            (S::Rotating, E::Stopping) => S::Stopping,
            (S::Stopping, E::Finalized) => S::Finalized,
            (S::Stopping, E::Recovered) => S::Recovered,
            _ => return Err(self.illegal(&event)),
        };
        if self.state == S::Paused && next == S::Recording && self.warning_until == Until::GoesOn {
            self.warning = None;
            self.warning_until = Until::End;
        }
        self.state = next;
        Ok(())
    }

    /// Build the honest [`RecordingError::IllegalTransition`] for `event` in the
    /// current state (a stable, secret-free event label).
    fn illegal(&self, event: &RecordingEvent) -> RecordingError {
        RecordingError::IllegalTransition {
            from: self.state,
            event: event_label(event).to_owned(),
        }
    }
}

impl Default for RecordingSession {
    fn default() -> Self {
        Self::new()
    }
}

/// A stable, secret-free label for a [`RecordingEvent`] used in the illegal-transition
/// error message (never carries the `Failed` message text or a segment index).
fn event_label(event: &RecordingEvent) -> &'static str {
    match event {
        RecordingEvent::PreflightStarted => "preflightStarted",
        RecordingEvent::CaptureStarted => "captureStarted",
        RecordingEvent::SegmentRotating => "segmentRotating",
        RecordingEvent::Paused => "paused",
        RecordingEvent::SegmentClosed { .. } => "segmentClosed",
        RecordingEvent::Warning { .. } => "warning",
        RecordingEvent::WarningChanged { .. } => "warningChanged",
        RecordingEvent::WarningEnded { .. } => "warningEnded",
        RecordingEvent::SilentSoFar { .. } => "silentSoFar",
        RecordingEvent::Stopping => "stopping",
        RecordingEvent::Finalized => "finalized",
        RecordingEvent::Recovered => "recovered",
        RecordingEvent::Failed { .. } => "failed",
    }
}

/// How much of a session is recorded, with the pauses left out: the closed
/// segments' own lengths and the run capture is in now. Never wall time — a session
/// paused for an hour has not recorded for an hour.
///
/// Fed the events the session machine ACCEPTED, each with the host's clock reading
/// (this module reads no clock), so it can never count what the machine refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecordingClock {
    recorded_ms: u64,
    running_since_epoch_ms: Option<u64>,
}

impl RecordingClock {
    /// The recorded time before the run in [`Self::running_since_epoch_ms`].
    pub fn recorded_ms(&self) -> u64 {
        self.recorded_ms
    }

    /// When the present run began, or `None` while nothing is captured.
    pub fn running_since_epoch_ms(&self) -> Option<u64> {
        self.running_since_epoch_ms
    }

    /// The wall clock went `ms` further than time did — the computer slept, or its clock
    /// was set — so the present run began that much later on it.
    pub fn skip(&mut self, ms: i64) {
        if let Some(since) = self.running_since_epoch_ms.as_mut() {
            *since = since.saturating_add_signed(ms);
        }
    }

    /// Fold one accepted event in.
    pub fn apply(&mut self, event: &RecordingEvent, now_epoch_ms: u64) {
        match event {
            // A rotation's second half finds the clock running already, and it
            // stays as it is: the next segment began where the last one ended.
            RecordingEvent::CaptureStarted => {
                self.running_since_epoch_ms.get_or_insert(now_epoch_ms);
            }
            RecordingEvent::SegmentClosed {
                track,
                pts_start,
                pts_end,
                ..
            } => {
                // A camera's file runs beside the screen's: the same minute twice.
                if track.as_deref() == Some("camera") {
                    return;
                }
                let Some(since) = self.running_since_epoch_ms else {
                    return;
                };
                let length = segment_length_ms(*pts_start, *pts_end)
                    .unwrap_or_else(|| now_epoch_ms.saturating_sub(since));
                self.recorded_ms = self.recorded_ms.saturating_add(length);
                // Everything until now is in that length or was not recorded: a computer
                // that slept in the middle of a segment has an hour on its wall clock
                // that no file holds. What the next segment has already is a moment, and
                // counted when it closes.
                self.running_since_epoch_ms = Some(now_epoch_ms);
            }
            // What was captured is in a closed segment, or was never written.
            RecordingEvent::Paused => self.running_since_epoch_ms = None,
            // `keeper-rec` closes its last segment without saying so: what ran
            // until the end counts. A recorder that pauses first has nothing left.
            RecordingEvent::Stopping
            | RecordingEvent::Finalized
            | RecordingEvent::Recovered
            | RecordingEvent::Failed { .. } => {
                if let Some(since) = self.running_since_epoch_ms.take() {
                    self.recorded_ms = self
                        .recorded_ms
                        .saturating_add(now_epoch_ms.saturating_sub(since));
                }
            }
            RecordingEvent::PreflightStarted
            | RecordingEvent::SegmentRotating
            | RecordingEvent::Warning { .. }
            | RecordingEvent::WarningChanged { .. }
            | RecordingEvent::WarningEnded { .. }
            | RecordingEvent::SilentSoFar { .. } => {}
        }
    }
}

/// A closed segment's length by its bounds, or `None` when it did not say.
fn segment_length_ms(pts_start: Option<f64>, pts_end: Option<f64>) -> Option<u64> {
    let length = pts_end? - pts_start?;
    (length.is_finite() && length >= 0.0).then(|| (length * 1000.0).round() as u64)
}

/// Parse one `keeper-rec` → host NDJSON line into a [`RecordingEvent`], or `None`
/// when the line carries no recognized event (unrecognized / malformed lines are
/// dropped — never a panic). Pure and unit-tested.
///
/// **Provisional shape (code-owned).** The field names below are *provisional*, like
/// bbctl's provisional prose markers — the typed RPC contract is finalized in
/// 16.4/16.6. A line is a JSON object with an `"event"` discriminator:
///
/// - `"event":"state"` + `"state":"<s>"` — maps `"preflight"`, `"recording"`,
///   `"rotating"`, `"stopping"`, `"finalized"`, `"recovered"` to the matching event.
/// - `"event":"segmentClosed"` + `"index":<u32>` — [`RecordingEvent::SegmentClosed`].
/// - `"event":"warning"` + `"code"`/`"message"` — [`RecordingEvent::Warning`]
///   (Story 19.4; both fields best-effort, defaulted when missing/blank).
/// - `"event":"warningChanged"` + `"code"`/`"message"`/`"quiet"` —
///   [`RecordingEvent::WarningChanged`]; one without a code or a message is dropped, since
///   what stands is then as good.
/// - `"event":"warningEnded"` + `"code"`/`"message"` — [`RecordingEvent::WarningEnded`],
///   read as leniently as a warning.
/// - `"event":"silentSoFar"` + `"seconds"` — [`RecordingEvent::SilentSoFar`].
/// - `"event":"error"` + `"message":"<m>"` — [`RecordingEvent::Failed`].
///
/// Anything else (unknown `event`, unknown `state`, missing/mistyped field, non-JSON)
/// returns `None`.
pub fn parse_event(line: &str) -> Option<RecordingEvent> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let obj = value.as_object()?;
    match obj.get("event")?.as_str()? {
        "state" => match obj.get("state")?.as_str()? {
            "preflight" => Some(RecordingEvent::PreflightStarted),
            "recording" => Some(RecordingEvent::CaptureStarted),
            "rotating" => Some(RecordingEvent::SegmentRotating),
            "stopping" => Some(RecordingEvent::Stopping),
            "finalized" => Some(RecordingEvent::Finalized),
            "recovered" => Some(RecordingEvent::Recovered),
            _ => None,
        },
        "segmentClosed" => {
            let index = u32::try_from(obj.get("index")?.as_u64()?).ok()?;
            // The Story 17.1 enrichment (`path`/`bytes`/`track`) is read
            // best-effort: an absent or mistyped extra parses as `None` — a
            // bare index-only `segmentClosed` stays a legal event, never a
            // dropped one (the counter bump must survive a lean sidecar line).
            let path = obj
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let bytes = obj.get("bytes").and_then(serde_json::Value::as_u64);
            let track = obj
                .get("track")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            // Story 17.4's host-clock PTS bounds (seconds) — same best-effort
            // tolerance: absent/mistyped bounds degrade to `None`. A
            // non-finite value is rejected too, so the bounds persisted on the
            // manifest stay provably finite (`serde_json` refuses to serialize
            // NaN/Infinity, which would otherwise fail a terminal manifest
            // write for the whole session).
            let finite = |v: &serde_json::Value| v.as_f64().filter(|f| f.is_finite());
            let pts_start = obj.get("ptsStart").and_then(finite);
            let pts_end = obj.get("ptsEnd").and_then(finite);
            Some(RecordingEvent::SegmentClosed {
                index,
                path,
                bytes,
                track,
                pts_start,
                pts_end,
            })
        }
        "warning" => {
            // Story 19.4: the non-fatal warning line. Best-effort like
            // `segmentClosed`: a missing / mistyped / blank `code` or
            // `message` degrades to a stable, non-secret default and any
            // unknown extra key is ignored — the warning itself is never
            // dropped (a lost mic-loss signal would leave the user unwarned
            // while the mic track runs silent).
            let code = obj
                .get("code")
                .and_then(serde_json::Value::as_str)
                .filter(|code| !code.trim().is_empty())
                .unwrap_or("unknown")
                .to_owned();
            let message = obj
                .get("message")
                .and_then(serde_json::Value::as_str)
                .filter(|message| !message.trim().is_empty())
                .unwrap_or("keeper-rec reported a recording warning")
                .to_owned();
            Some(RecordingEvent::Warning { code, message })
        }
        "warningChanged" => Some(RecordingEvent::WarningChanged {
            code: words(obj, "code")?,
            message: words(obj, "message")?,
            quiet: obj.get("quiet").and_then(serde_json::Value::as_bool) == Some(true),
        }),
        "warningEnded" => Some(RecordingEvent::WarningEnded {
            code: words(obj, "code").unwrap_or_else(|| "unknown".to_owned()),
            message: words(obj, "message").unwrap_or_else(|| "The sound is back".to_owned()),
        }),
        "silentSoFar" => Some(RecordingEvent::SilentSoFar {
            seconds: obj
                .get("seconds")?
                .as_f64()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)?,
        }),
        "error" => {
            // A malformed / absent `message` must NOT swallow the failure — surface a
            // `Failed` with a generic, non-secret fallback so the machine still reaches
            // its `Failed` terminal (a lost error would strand the session as if capture
            // were still live).
            let message = obj
                .get("message")
                .and_then(serde_json::Value::as_str)
                // A present-but-blank message is as useless as an absent one:
                // filter it so the loud-failure triad (tray/notification/banner,
                // Story 18.4) always names a reason, never "Recording failed — ".
                // Mirrors the `warning` arm's blank-filter above.
                .filter(|message| !message.trim().is_empty())
                .unwrap_or("keeper-rec reported an unspecified error")
                .to_owned();
            Some(RecordingEvent::Failed { message })
        }
        _ => None,
    }
}

/// How loud a sidecar diagnostic line is in `keeper.log` ([`parse_log`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarLogLevel {
    /// Written only while Debug mode is on — the trail (which microphone a
    /// session opened).
    Info,
    /// Written always — something went wrong (a microphone that vanished or
    /// went quiet, and what the recording switched to).
    Warn,
}

/// One line `keeper-rec` wants in `keeper.log` and nowhere else
/// (`{"event":"log","level":"info"|"warn","message":…}`). Never a
/// [`RecordingEvent`]: it changes no state and nobody is shown it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarLog {
    /// The level the line is written at.
    pub level: SidecarLogLevel,
    /// The sidecar's sentence, control characters removed and at most
    /// [`SIDECAR_LOG_MAX_CHARS`] long — one line in the log, always.
    pub message: String,
}

/// The longest sidecar log message kept, in characters.
pub const SIDECAR_LOG_MAX_CHARS: usize = 500;

/// Parse one `keeper-rec` stdout line as a [`SidecarLog`], or `None` when it
/// is not a `log` event or carries no message. An unknown or missing `level`
/// is written as [`SidecarLogLevel::Warn`]: a line the sidecar thought worth
/// sending must not vanish behind Debug mode because its level was garbled.
pub fn parse_log(line: &str) -> Option<SidecarLog> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let obj = value.as_object()?;
    if obj.get("event")?.as_str()? != "log" {
        return None;
    }
    let level = match obj.get("level").and_then(serde_json::Value::as_str) {
        Some("info") => SidecarLogLevel::Info,
        _ => SidecarLogLevel::Warn,
    };
    let message: String = obj
        .get("message")?
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .take(SIDECAR_LOG_MAX_CHARS)
        .collect();
    let message = message.trim();
    (!message.is_empty()).then(|| SidecarLog {
        level,
        message: message.to_owned(),
    })
}

// --- NDJSON-RPC request/response wire half (Story 16.4, AD-34) -----------------
//
// The host→sidecar request channel: id-correlated, one JSON object per line.
// Everything here is pure string/JSON logic — the round-trip I/O (spawn, piped
// stdin, id-correlated read, reap) lives only in the shell port
// (`keeper/src/recorder.rs`, `#[cfg(desktop)]`), keeping the dependency firewall
// intact.

/// The NDJSON-RPC protocol version keeper expects `keeper-rec` to speak (Story
/// 16.4, AD-34). Carried by the `getCapabilities` handshake: the sidecar reports
/// its version in `result.protocolVersion` and the host compares it against this
/// constant via [`verify_protocol_version`]. A mismatch is an honest
/// [`CoreError::Unsupported`], never a crash.
///
/// The sidecar hardcodes the same value in
/// `tools/keeper-rec/Sources/keeper-rec/main.swift` (`capabilitiesResult`) — there
/// is no shared source of truth across the language boundary, so bump both
/// together; a drift surfaces at runtime as an honest `Unsupported`, not silently.
///
/// Story 17.4 (NFR-22) added the additive `ptsStart`/`ptsEnd` fields (original
/// capture-clock seconds) to the sidecar's `segmentClosed` event, consumed
/// tolerantly by [`parse_event`] — per the additive-change precedent (16.5's
/// `requestScreenRecording`, 16.6's `startRecording`/`stop`) the version stays 1.
///
/// Story 19.5 added the additive, always-present `fps` field to
/// `startRecording` (like `segmentMB`), decoded best-effort by the sidecar with
/// a default of 30 when absent — per the same additive precedent the version
/// stays 1.
///
/// Story 20.1 added the additive `cameraEnabled`/`cameraDeviceId`
/// `startRecording` fields (absent = camera off, preserving the pre-20.1
/// wire), the `requestCamera` method, and `segmentClosed{track:"camera"}`
/// lines (the `track` field existed since 17.1) — per the same additive
/// precedent the version stays 1.
pub const PROTOCOL_VERSION: u32 = 1;

/// The shared disk-guard hard floor in bytes (Story 19.5; 2 GiB): the minimum
/// free space the destination volume must have for a Recording Session to
/// start. Story 18.5's *live* during-recording guard consumes the same constant
/// — a probe below this floor while recording triggers the graceful
/// stop-and-finalize leg of [`plan_disk_guard_action`]; the pre-Start leg stays
/// [`evaluate_destination`]. An authored default — product-owner sign-off at
/// phase release (PRD §14.7), changeable in this one edit; never a settings row.
pub const RECORDING_MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The live disk-guard warn threshold in bytes (Story 18.5; 10 GiB, same binary
/// idiom as the 2 GiB [`RECORDING_MIN_FREE_BYTES`] floor): free space below this
/// while recording raises the persistent low-disk warning (tray ⚠ line, banner
/// amber, one native notification) without interrupting capture. An authored
/// default — product-owner sign-off at phase release (PRD §14.7), changeable in
/// this one edit; never a settings row.
pub const RECORDING_WARN_FREE_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Decide whether the destination folder can host a Recording Session (Story
/// 19.5, AD-33) from already-probed facts — pure and platform-free, so the
/// low-free-space path unit-tests by injecting a small `free_bytes`, never by
/// filling a real disk. The SHELL gathers the facts (`create_dir_all` →
/// `creatable_or_exists`, a probe-file write+remove → `writable`, an
/// `available_space` probe → `free_bytes`) and calls this BEFORE creating any
/// session folder or spawning the sidecar; a rejection means no capture begins.
///
/// Rejections are ordered by actionability: a folder that cannot exist at all
/// ([`DestinationRejection::NotADirectory`]) trumps writability, which trumps
/// free space — the user fixes the most fundamental problem first.
pub fn evaluate_destination(
    creatable_or_exists: bool,
    writable: bool,
    free_bytes: u64,
    min_free_bytes: u64,
) -> Result<(), DestinationRejection> {
    if !creatable_or_exists {
        return Err(DestinationRejection::NotADirectory);
    }
    if !writable {
        return Err(DestinationRejection::NotWritable);
    }
    if free_bytes < min_free_bytes {
        return Err(DestinationRejection::InsufficientSpace {
            free_bytes,
            required_bytes: min_free_bytes,
        });
    }
    Ok(())
}

// --- Live disk-space guard policy (Story 18.5, AD-33/AD-39) --------------------
//
// The during-recording twin of `evaluate_destination`: pure, platform-free
// policy over an already-probed free-space figure. The SHELL measures (the same
// `fs4::available_space` probe the pre-start gate uses, on a ~1 Hz tick while a
// session is live) and executes the returned action; core alone owns the
// thresholds, the warn/floor decision, the one-shot latching, and the
// user-facing copy — so the whole guard unit-tests by injecting a simulated
// `free_bytes`, never by filling a real disk.

/// The instantaneous band a probed free-space figure falls into (Story 18.5):
/// the stateless half of the live disk guard. `free < floor` ⇒ [`Stop`],
/// `floor ≤ free < warn` ⇒ [`Warn`], else [`Ok`] — boundaries deliberately
/// mirror [`evaluate_destination`]'s `<` guard (exactly the floor still warns
/// rather than stops; exactly the warn threshold is still Ok).
///
/// [`Stop`]: DiskGuardDecision::Stop
/// [`Warn`]: DiskGuardDecision::Warn
/// [`Ok`]: DiskGuardDecision::Ok
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskGuardDecision {
    /// Free space is comfortably above the warn threshold — no action.
    Ok,
    /// Free space is below the warn threshold but at or above the hard floor —
    /// warn and keep recording.
    Warn,
    /// Free space is below the hard floor — gracefully stop-and-finalize.
    Stop,
}

/// Classify a probed free-space figure against the guard thresholds (Story
/// 18.5). Pure and stateless; the once-per-event latching lives one layer up in
/// [`plan_disk_guard_action`]. A failed probe must be reported by the shell as
/// `u64::MAX` ("plenty", fail-open) — never as 0, which would read as a full
/// volume and force a spurious stop.
pub fn evaluate_disk_guard(
    free_bytes: u64,
    warn_bytes: u64,
    floor_bytes: u64,
) -> DiskGuardDecision {
    if free_bytes < floor_bytes {
        DiskGuardDecision::Stop
    } else if free_bytes < warn_bytes {
        DiskGuardDecision::Warn
    } else {
        DiskGuardDecision::Ok
    }
}

/// The per-session one-shot memory of the live disk guard (Story 18.5): which
/// of the two distinct events already fired. Fresh (`Default`) at every session
/// start; owned by the shell's guard task alongside its probe loop.
///
/// Deliberately never resets when space recovers: the sticky warning stays (the
/// 19.4 model — ending/acknowledging the session clears it) and the stop is
/// never re-issued.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskGuardLatch {
    /// The warn-onset event already fired (warning raised + one notification).
    pub warned: bool,
    /// The hard-floor stop already fired (graceful stop requested + one
    /// notification). Once set, every later tick plans [`DiskGuardAction::None`].
    pub stopped: bool,
}

/// What the shell must execute for one guard tick (Story 18.5): nothing, raise
/// the persistent low-disk warning once, or gracefully stop-and-finalize once.
/// Carries the exact user-facing copy so the shell never words anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskGuardAction {
    /// Nothing to do this tick (healthy band, repeat of an already-latched
    /// event, or post-stop).
    None,
    /// Raise the sticky low-disk warning (tray ⚠ line + banner amber) and post
    /// one native notification. Recording continues.
    Warn {
        /// The user-facing warning copy, naming the probed free space.
        message: String,
    },
    /// Request the graceful stop (the same idempotent trigger as the user's
    /// Stop — `Stopping` → `Finalized`, never a `Failed` fault), set the sticky
    /// reason, and post one native notification.
    Stop {
        /// The user-facing stop-reason copy.
        message: String,
    },
}

/// Plan the shell's action for one guard tick from a probed (or simulated)
/// free-space figure (Story 18.5): the latched layer over
/// [`evaluate_disk_guard`]. Each distinct event is returned **at most once per
/// session** — the warn onset once, the hard-floor stop once *even if a warn
/// already fired* (two distinct events; a user who ignored the warn must still
/// be pinged by the stop) — and a session that plunges straight past both
/// thresholds in one tick plans only the Stop. After the stop fired, every
/// tick plans [`DiskGuardAction::None`], whatever the band: the stop is never
/// re-issued and a recovered volume never resurrects the guard mid-session.
pub fn plan_disk_guard_action(
    free_bytes: u64,
    warn_bytes: u64,
    floor_bytes: u64,
    latch: &mut DiskGuardLatch,
) -> DiskGuardAction {
    if latch.stopped {
        return DiskGuardAction::None;
    }
    match evaluate_disk_guard(free_bytes, warn_bytes, floor_bytes) {
        DiskGuardDecision::Stop => {
            latch.stopped = true;
            DiskGuardAction::Stop {
                message: "Recording stopped — low disk".to_owned(),
            }
        }
        DiskGuardDecision::Warn if !latch.warned => {
            latch.warned = true;
            DiskGuardAction::Warn {
                message: format!("Low disk space — {} free", format_gb(free_bytes)),
            }
        }
        DiskGuardDecision::Warn | DiskGuardDecision::Ok => DiskGuardAction::None,
    }
}

/// Build the one-line `getCapabilities` request (no trailing newline — the shell
/// port owns line framing). Wire shape: `{"id":<id>,"method":"getCapabilities"}`.
pub fn capabilities_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "getCapabilities" }).to_string()
}

/// Build the one-line `listSources` request (no trailing newline — the shell port
/// owns line framing). Wire shape: `{"id":<id>,"method":"listSources"}`.
pub fn list_sources_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "listSources" }).to_string()
}

/// Build the one-line `requestScreenRecording` request (Story 16.5, AD-36; no
/// trailing newline — the shell port owns line framing). Wire shape:
/// `{"id":<id>,"method":"requestScreenRecording"}`. Additive to the v1 protocol —
/// keeper and keeper-rec ship in lockstep, so [`PROTOCOL_VERSION`] is unchanged.
pub fn request_screen_recording_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "requestScreenRecording" }).to_string()
}

/// Build the one-line `requestMicrophone` request (Story 19.3, FR-69, AD-36; no
/// trailing newline — the shell port owns line framing). Wire shape:
/// `{"id":<id>,"method":"requestMicrophone"}`. Only ever sent lazily — when the
/// user enables the mic source, never preemptively. Additive to the v1 protocol
/// — keeper and keeper-rec ship in lockstep, so [`PROTOCOL_VERSION`] is
/// unchanged (the 16.5 `requestScreenRecording` precedent).
pub fn request_microphone_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "requestMicrophone" }).to_string()
}

/// Build the one-line `requestCamera` request (Story 20.1, FR-70, AD-36; no
/// trailing newline — the shell port owns line framing). Wire shape:
/// `{"id":<id>,"method":"requestCamera"}`. Only ever sent lazily — when the
/// user enables the Webcam switch, never preemptively (the 19.3 mic
/// precedent verbatim). Additive to the v1 protocol — keeper and keeper-rec
/// ship in lockstep, so [`PROTOCOL_VERSION`] is unchanged.
pub fn request_camera_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "requestCamera" }).to_string()
}

/// A single-application capture target (Story 19.1) — the running process id and
/// bundle identifier the sidecar re-resolves live against `SCShareableContent` at
/// Start. Pure data; no platform token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationTarget {
    /// The application's running process id.
    pub pid: i32,
    /// The application's bundle identifier.
    pub bundle_id: String,
}

/// The microphone selection of one capture session (Story 19.3, FR-69, AD-36)
/// — present on [`SessionParams`] only when the mic source is enabled. Pure
/// data; no platform token (the device id is an opaque string the sidecar
/// resolves against its own enumeration).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicSelection {
    /// The selected input device's unique id, or `None` for the system default
    /// input.
    pub device_id: Option<String>,
    /// Whether the sidecar should produce this session's microphone through
    /// the OS voice-processing (acoustic-echo-cancelling) path (Story 22.7) —
    /// read from the registry at Start, `true` by default. Rides the wire as
    /// `echoCancellation` INSIDE the mic block, so a mic-off session's request
    /// is byte-for-byte unchanged. A sidecar that cannot honour it degrades to
    /// the plain mic with a non-fatal `warning`; the host never fails a start
    /// over it.
    pub echo_cancellation: bool,
}

/// The camera selection of one capture session (Story 20.1, FR-70, AD-37) —
/// present on [`SessionParams`] only when the webcam source is enabled. Pure
/// data; no platform token (the device id is an opaque string the sidecar
/// resolves against its own enumeration, falling back to the system default
/// camera when the id vanished). The sidecar then records the camera as its
/// own separate `camera-####.mov` per segment — never a track inside
/// `screen-####`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraSelection {
    /// The selected camera's unique id, or `None` for the system default
    /// camera.
    pub device_id: Option<String>,
}

/// The parameters of one capture session (Story 16.6, FR-68/FR-69/FR-71, AD-37).
///
/// The host owns the output path (directory + local-time-stamped filename); the
/// sidecar creates parent directories as needed and writes exactly this file.
/// The video target is additive (Story 19.1): `application` (`Some`) scopes
/// capture to one app's windows and **wins** over `display_id`; otherwise
/// `display_id` picks a specific display (`None` = the main display), the
/// unchanged 16.6 path. `system_audio` toggles the AAC system-audio track (with
/// keeper's own process audio excluded — FR-69).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionParams {
    /// Absolute path of the `.mov` file to write.
    pub output_path: String,
    /// The macOS display id to capture, or `None` for the main display. Ignored
    /// when `application` is `Some` (an application target wins).
    pub display_id: Option<u32>,
    /// The single-application capture target (Story 19.1), or `None` for a
    /// display target. When `Some`, the wire carries `applicationPid`+`bundleId`
    /// and omits `displayId`.
    pub application: Option<ApplicationTarget>,
    /// Whether to capture system audio (true in the walking skeleton).
    pub system_audio: bool,
    /// The microphone selection (Story 19.3, FR-69), or `None` when the mic
    /// source is off (the default). When `Some`, the wire carries
    /// `micEnabled:true` (+ `micDeviceId` when a specific device is picked)
    /// and the sidecar writes the mic as its own, unmixed AAC track.
    pub microphone: Option<MicSelection>,
    /// The camera selection (Story 20.1, FR-70), or `None` when the webcam
    /// source is off (the default). When `Some`, the wire carries
    /// `cameraEnabled:true` (+ `cameraDeviceId` when a specific device is
    /// picked) and the sidecar writes a separate `camera-####.mov` per
    /// segment beside `screen-####`.
    pub camera: Option<CameraSelection>,
    /// Segment size in decimal MB before a gapless rotation (Story 17.5,
    /// FR-72); the sidecar's `segmentMB`.
    pub segment_mb: u32,
    /// Duration-cap rotation fallback in whole seconds (Story 17.5, FR-72);
    /// the sidecar's `maxSegmentSeconds`.
    pub max_segment_seconds: u32,
    /// Capture frame rate (Story 19.5): 30 (default) or 60, already normalized
    /// by the registry read; the sidecar's `fps` (normalized again defensively
    /// Swift-side, so a bad value can never reach `SCStreamConfiguration`).
    pub fps: u32,
    /// Video codec (Story 21.1): `"h264"` or `"hevc"`, already normalized by
    /// the registry read; the sidecar's additive `codec` param (absent ⇒
    /// h264 — older wire preserved; normalized again Swift-side).
    pub codec: String,
    /// Capture scale percent (Story 21.2): 100/75/50, already normalized; the
    /// sidecar's additive `scalePercent` param (absent ⇒ 100).
    pub scale_percent: u32,
    /// Audio-only session (Story 21.3): no SCStream video output, no video
    /// track — `audio-####.m4a` segments. The sidecar's additive `audioOnly`
    /// param (absent ⇒ false, the classic video path).
    pub audio_only: bool,
}

/// Build the one-line `startRecording` request (Story 16.6 + 17.5 + 19.5; no
/// trailing newline — the shell port owns line framing). Wire shape:
/// `{"id":<id>,"method":"startRecording","params":{"path":…,"systemAudio":…,
/// "segmentMB":…,"maxSegmentSeconds":…,"fps":…[,"displayId":…]}}`. `segmentMB`
/// / `maxSegmentSeconds` (17.5) and the always-present `fps` (19.5) are
/// additive fields the sidecar reads best-effort (defaulting when absent), so —
/// per the additive precedent — keeper and keeper-rec ship in lockstep and
/// [`PROTOCOL_VERSION`] is unchanged. The destination stays fully host-side:
/// there is no `dir` wire field; the sidecar keeps deriving its directory from
/// the one absolute `path`.
pub fn start_recording_request(id: u64, params: &SessionParams) -> String {
    let mut wire = serde_json::json!({
        "path": params.output_path,
        "systemAudio": params.system_audio,
        "segmentMB": params.segment_mb,
        "maxSegmentSeconds": params.max_segment_seconds,
        "fps": params.fps,
        // Additive (Story 21.1/21.2): absent ⇒ h264 / 100 on older sidecars.
        "codec": params.codec,
        "scalePercent": params.scale_percent,
        // Additive (Story 21.3): absent ⇒ the classic video session.
        "audioOnly": params.audio_only,
    });
    // An application target wins (Story 19.1): emit `applicationPid`+`bundleId`
    // and omit `displayId` entirely, so the sidecar builds an app-scoped filter.
    // Otherwise emit `displayId` only when a specific display was picked — the
    // 16.6 display path stays byte-for-byte unchanged.
    if let Some(application) = &params.application {
        wire["applicationPid"] = application.pid.into();
        wire["bundleId"] = application.bundle_id.clone().into();
    } else if let Some(display_id) = params.display_id {
        wire["displayId"] = display_id.into();
    }
    // The mic source (Story 19.3): additive fields, absent entirely while the
    // mic is off so the 16.6/19.2 wire stays byte-for-byte unchanged.
    // `micDeviceId` is emitted only for a specific device — its absence with
    // `micEnabled:true` means the system default input.
    if let Some(microphone) = &params.microphone {
        wire["micEnabled"] = true.into();
        if let Some(device_id) = &microphone.device_id {
            wire["micDeviceId"] = device_id.clone().into();
        }
        // Acoustic echo cancellation (Story 22.7): emitted ONLY here, inside
        // the mic block, so a mic-off session's wire keeps carrying no audio
        // knobs at all. Additive like every field before it —
        // `PROTOCOL_VERSION` stays 1 — and, like every field before it, absent
        // means OFF sidecar-side: the processing is opt-in (owner decision
        // 2026-08-05), so an older sidecar records the plain microphone.
        wire["echoCancellation"] = microphone.echo_cancellation.into();
    }
    // The webcam source (Story 20.1): additive fields, absent entirely while
    // the camera is off so the pre-20.1 wire stays byte-for-byte unchanged.
    // `cameraDeviceId` is emitted only for a specific device — its absence
    // with `cameraEnabled:true` means the system default camera.
    if let Some(camera) = &params.camera {
        wire["cameraEnabled"] = true.into();
        if let Some(device_id) = &camera.device_id {
            wire["cameraDeviceId"] = device_id.clone().into();
        }
    }
    serde_json::json!({ "id": id, "method": "startRecording", "params": wire }).to_string()
}

/// Build the one-line `quietMicAlarm` request: the person knows that the microphone is
/// silent, and the sidecar says it no more until it was heard again. A sidecar that does not
/// know it answers with an error nobody waits for.
pub fn quiet_mic_alarm_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "quietMicAlarm" }).to_string()
}

/// Build the one-line `stop` request (Story 16.6; no trailing newline — the shell
/// port owns line framing). Wire shape: `{"id":<id>,"method":"stop"}`. The sidecar
/// answers with `stopping`/`finalized` (or `error`) *events*, then exits.
pub fn stop_recording_request(id: u64) -> String {
    serde_json::json!({ "id": id, "method": "stop" }).to_string()
}

/// Extract the correlation `id` from one sidecar stdout line, or `None` when the
/// line is not an id-carrying response (an unsolicited event, garbage, a blank —
/// anything the awaiting reader should skip). Pure and tolerant: never a panic.
pub fn response_id(line: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    value.as_object()?.get("id")?.as_u64()
}

/// Shorthand for a non-secret [`RecordingError::Protocol`].
fn protocol_error(message: impl Into<String>) -> RecordingError {
    RecordingError::Protocol(message.into())
}

/// Unwrap the `result` object out of one id-correlated response line, surfacing a
/// sidecar `{id,error}` answer and any malformed/missing `result` as
/// [`RecordingError::Protocol`]. `method` labels the failing call in the message.
fn response_result(line: &str, method: &str) -> Result<serde_json::Value, RecordingError> {
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| protocol_error(format!("{method}: response is not valid JSON: {e}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| protocol_error(format!("{method}: response is not a JSON object")))?;
    if let Some(error) = obj.get("error") {
        let code = error
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("no message");
        return Err(protocol_error(format!(
            "{method}: keeper-rec answered with an error: {code}: {message}"
        )));
    }
    obj.get("result")
        .cloned()
        .ok_or_else(|| protocol_error(format!("{method}: response carries no result object")))
}

/// Parse one TCC permission string out of the response's `permissions` object.
fn parse_tcc(
    permissions: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<TccPermission, RecordingError> {
    let raw = permissions
        .get(key)
        .cloned()
        .ok_or_else(|| protocol_error(format!("getCapabilities: missing permission {key:?}")))?;
    serde_json::from_value(raw).map_err(|e| {
        protocol_error(format!(
            "getCapabilities: unrecognized permission state for {key:?}: {e}"
        ))
    })
}

/// Parse the id-correlated `getCapabilities` response line into a
/// [`RecordingCapabilitiesVm`] (Story 16.4, AD-34).
///
/// Wire → VM mapping is deliberate (the contract shape is the invariant; field
/// lists stay code-owned): the wire carries `macos` and a nested
/// `permissions{screenRecording,microphone,camera}` object, the VM surfaces
/// `macosVersion` and flattened per-TCC states. A sidecar `error` answer and any
/// malformed / missing field surface as [`RecordingError::Protocol`] — never a
/// panic. The protocol-*version* comparison is separate: [`verify_protocol_version`].
pub fn parse_capabilities_result(line: &str) -> Result<RecordingCapabilitiesVm, RecordingError> {
    let result = response_result(line, "getCapabilities")?;
    let obj = result
        .as_object()
        .ok_or_else(|| protocol_error("getCapabilities: result is not an object"))?;
    let protocol_version = obj
        .get("protocolVersion")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| protocol_error("getCapabilities: missing/mistyped protocolVersion"))?;
    let macos_version = obj
        .get("macos")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| protocol_error("getCapabilities: missing/mistyped macos version"))?
        .to_owned();
    let features = obj
        .get("features")
        .cloned()
        .ok_or_else(|| protocol_error("getCapabilities: missing features object"))
        .and_then(|raw| {
            serde_json::from_value(raw)
                .map_err(|e| protocol_error(format!("getCapabilities: malformed features: {e}")))
        })?;
    let permissions = obj
        .get("permissions")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| protocol_error("getCapabilities: missing permissions object"))?;
    Ok(RecordingCapabilitiesVm {
        protocol_version,
        macos_version,
        features,
        screen_recording: parse_tcc(permissions, "screenRecording")?,
        microphone: parse_tcc(permissions, "microphone")?,
        camera: parse_tcc(permissions, "camera")?,
    })
}

/// Parse the id-correlated `listSources` response line into a
/// [`RecordingSourcesVm`] (Story 16.4, AD-34). The wire `result` matches the VM
/// shape field-for-field; a sidecar `error` answer and any malformed / missing
/// field surface as [`RecordingError::Protocol`] — never a panic.
pub fn parse_sources_result(line: &str) -> Result<RecordingSourcesVm, RecordingError> {
    let result = response_result(line, "listSources")?;
    serde_json::from_value(result)
        .map_err(|e| protocol_error(format!("listSources: malformed result: {e}")))
}

/// Parse the id-correlated `requestScreenRecording` response line (Story 16.5,
/// AD-36) into the sidecar-reported grant outcome (`result.granted`). `true`
/// means the OS reports the grant green after the request; `false` means it was
/// not granted (an explicit denial, a dismissed prompt, or a prior denial where
/// no prompt is shown at all). A sidecar `error` answer and any malformed /
/// missing field surface as [`RecordingError::Protocol`] — never a panic.
pub fn parse_request_screen_recording_result(line: &str) -> Result<bool, RecordingError> {
    let result = response_result(line, "requestScreenRecording")?;
    result
        .as_object()
        .and_then(|obj| obj.get("granted"))
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| protocol_error("requestScreenRecording: missing/mistyped granted"))
}

/// Parse the id-correlated `requestMicrophone` response line (Story 19.3,
/// FR-69, AD-36) into the sidecar-reported post-request TCC state
/// (`result.status`). Unlike Screen Recording's two-valued preflight, the
/// sidecar's audio-permission probe reports the authoritative granted /
/// denied / notDetermined tri-state directly, so no session-flag lifting is
/// needed here. A sidecar `error` answer and any malformed / missing field
/// surface as [`RecordingError::Protocol`] — never a panic.
pub fn parse_request_microphone_result(line: &str) -> Result<TccPermission, RecordingError> {
    let result = response_result(line, "requestMicrophone")?;
    let raw = result
        .as_object()
        .and_then(|obj| obj.get("status"))
        .cloned()
        .ok_or_else(|| protocol_error("requestMicrophone: missing status"))?;
    serde_json::from_value(raw)
        .map_err(|e| protocol_error(format!("requestMicrophone: unrecognized status: {e}")))
}

/// Parse the id-correlated `requestCamera` response line (Story 20.1, FR-70,
/// AD-36) into the sidecar-reported post-request TCC state (`result.status`)
/// — the `parse_request_microphone_result` twin for the `.video` media type.
/// A sidecar `error` answer and any malformed / missing field surface as
/// [`RecordingError::Protocol`] — never a panic.
pub fn parse_request_camera_result(line: &str) -> Result<TccPermission, RecordingError> {
    let result = response_result(line, "requestCamera")?;
    let raw = result
        .as_object()
        .and_then(|obj| obj.get("status"))
        .cloned()
        .ok_or_else(|| protocol_error("requestCamera: missing status"))?;
    serde_json::from_value(raw)
        .map_err(|e| protocol_error(format!("requestCamera: unrecognized status: {e}")))
}

/// Lift the sidecar's two-valued Screen Recording preflight into the honest
/// tri-state (Story 16.5, FR-67, AD-36) — pure and total, unit-tested without a
/// Mac.
///
/// `preflight` is the sidecar's non-prompting probe (which cannot distinguish an
/// explicit denial from a never-requested state, so it reports `NotDetermined`
/// for both); `requested` is the host's *session* "already requested this app
/// lifetime" flag. Mapping:
///
/// - `Granted → Granted` (regardless of the flag),
/// - `Denied → Denied` (a future preflight that CAN confirm a denial is honored),
/// - `NotDetermined + not yet requested → NotYetRequested` (the OS prompt is
///   still available),
/// - `NotDetermined + already requested → Denied` (the one real prompt per app
///   lifetime is spent; the fix path is System Settings).
pub fn resolve_screen_recording_access(
    preflight: TccPermission,
    requested: bool,
) -> ScreenRecordingAccess {
    match (preflight, requested) {
        (TccPermission::Granted, _) => ScreenRecordingAccess::Granted,
        (TccPermission::Denied, _) => ScreenRecordingAccess::Denied,
        (TccPermission::NotDetermined, false) => ScreenRecordingAccess::NotYetRequested,
        (TccPermission::NotDetermined, true) => ScreenRecordingAccess::Denied,
    }
}

/// Map a live mic/camera TCC state onto the shared pre-flight tri-state
/// (Story 20.2, FR-67, AD-36) — pure and total, unit-tested without a Mac.
///
/// Unlike screen (whose non-prompting preflight is two-valued and needs the
/// session "already requested" flag to tell a denial from a never-asked state),
/// `AVCaptureDevice.authorizationStatus` is a true tri-state, so the mapping is
/// direct and needs no persisted flag: `Granted → Granted`, `Denied → Denied`,
/// `NotDetermined → NotYetRequested` (the OS prompt is still available).
pub fn resolve_source_access(tcc: TccPermission) -> ScreenRecordingAccess {
    match tcc {
        TccPermission::Granted => ScreenRecordingAccess::Granted,
        TccPermission::Denied => ScreenRecordingAccess::Denied,
        TccPermission::NotDetermined => ScreenRecordingAccess::NotYetRequested,
    }
}

/// Resolve the full pre-flight [`RecordingPermissionVm`] over the three
/// permission legs (Story 20.2, FR-67, AD-36) — the single, pure Start gate.
///
/// `microphone`/`camera` are `Some` iff that source is enabled (a disabled
/// leg is `None`, renders no row, and never gates Start). `can_start` is
/// `true` only when Screen Recording is `Granted` **and** every enabled leg
/// is `Granted` — an enabled source whose permission is not granted is a
/// blocking permission.
pub fn resolve_recording_permission(
    screen_recording: ScreenRecordingAccess,
    microphone: Option<ScreenRecordingAccess>,
    camera: Option<ScreenRecordingAccess>,
) -> RecordingPermissionVm {
    fn leg_green(leg: Option<ScreenRecordingAccess>) -> bool {
        leg.is_none_or(|access| access == ScreenRecordingAccess::Granted)
    }
    RecordingPermissionVm {
        screen_recording,
        microphone,
        camera,
        can_start: screen_recording == ScreenRecordingAccess::Granted
            && leg_green(microphone)
            && leg_green(camera),
    }
}

/// Extract just `result.protocolVersion` from a `getCapabilities` response line —
/// nothing else (Story 16.4, AD-34). The handshake must run *before* the full
/// result shape is validated: a future sidecar whose result shape changed across a
/// version bump must still surface an honest version [`CoreError::Unsupported`]
/// (via [`verify_protocol_version`]), not a shape [`RecordingError::Protocol`] from
/// [`parse_capabilities_result`]. A sidecar `error` answer or a missing/mistyped
/// `protocolVersion` is a genuine protocol fault (version cannot be negotiated).
pub fn response_protocol_version(line: &str) -> Result<u32, RecordingError> {
    let result = response_result(line, "getCapabilities")?;
    result
        .as_object()
        .and_then(|obj| obj.get("protocolVersion"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| protocol_error("getCapabilities: missing/mistyped protocolVersion"))
}

/// Compare the sidecar-reported protocol version against [`PROTOCOL_VERSION`]
/// (Story 16.4, AD-34). A reachable, parseable sidecar that speaks a different
/// protocol is an *unsupported* condition — the honest not-available funnel —
/// never a crash. (A response we cannot even parse is instead a
/// [`RecordingError::Protocol`] fault, surfaced by the parse fns.)
pub fn verify_protocol_version(reported: u32) -> Result<(), CoreError> {
    if reported == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(CoreError::Unsupported(format!(
            "unsupported keeper-rec protocol version {reported} (keeper speaks {PROTOCOL_VERSION})"
        )))
    }
}

// --- Session folder, manifest.json & segment ledger (Story 17.2, FR-71, AD-33) --
//
// The per-session folder `keeper-rec <local ts>/` holds the `screen-####.mov`
// segments plus an atomically-written `manifest.json` an external reader (or
// keeper's own 17.3 recovery) can always parse consistently. Everything here is
// `std::fs` + serde only — firewall-clean (no shell, no Apple framework, no
// process API). The shell's event sink owns the flow: `create` at start,
// `record_segment` per enriched `segmentClosed` (a *live* view), and at its end
// one [`HeldSession`] closes or finishes it, whose ledger is read from the disk
// (the authoritative segment list). Core is time-agnostic — the local-timestamp
// string is supplied by the shell, never generated here.

/// The `manifest.json` schema version (Story 17.2).
pub const MANIFEST_VERSION: u32 = 1;

/// Screen-track segment files are named `screen-####.mov`. The terminal
/// reconcile ingests only the session's own stem prefixes (this one and
/// [`CAMERA_SEGMENT_STEM_PREFIX`], Story 20.1), so a stray `*.mov` (a user
/// drop) with a trailing digit run never pollutes the authoritative ledger.
pub(crate) const SEGMENT_STEM_PREFIX: &str = "screen-";

/// Camera-track segment files are named `camera-####.mov` (Story 20.1,
/// FR-70/FR-73): the optional webcam's own separate per-segment file, sharing
/// the session folder and the segment index space with `screen-####` —
/// disambiguated in the ledger by `track`, never by index alone.
pub(crate) const CAMERA_SEGMENT_STEM_PREFIX: &str = "camera-";

/// Audio-only-track segment files are named `audio-####.m4a` (Story 21.3), or
/// `audio-####.ogg` where Linux's recorder found no AAC encoder.
pub(crate) const AUDIO_SEGMENT_STEM_PREFIX: &str = "audio-";

/// The suffix `keeper-rec` writes an UNFINISHED segment under (Story 41.3,
/// FR-133, AD-69): the writer's output file is `<name>.<ext>.partial` for the
/// whole of its life, renamed onto `<name>.<ext>` — atomically, in the same
/// directory — the instant `finishWriting` returns.
///
/// It is the only in-progress marker in the system: no lock file, no sidecar
/// state file, nothing to fall out of step with the bytes. `keeper-sync`'s
/// tier-0 corpus carries the matching `*.partial` name rule, so a segment
/// mid-write is invisible to the commit path without the sync crate learning
/// anything about recording; here it means the opposite thing — a name a
/// finished session must never leave behind, and one the ledger never carries.
pub const PARTIAL_SEGMENT_SUFFIX: &str = ".partial";

/// Split a directory entry's file name into the name it will carry once
/// finished and whether it is still being written (Story 41.3).
///
/// Everything downstream reasons about the FINAL name — `screen-0003.mov`
/// decides the track and the index whether or not `.partial` is still on the
/// end — so this one split is what keeps the suffix from having to be
/// special-cased in each rule.
fn split_partial_suffix(file: &str) -> (&str, bool) {
    match file.strip_suffix(PARTIAL_SEGMENT_SUFFIX) {
        Some(finished) => (finished, true),
        None => (file, false),
    }
}

/// The first line of a git-LFS pointer file, byte for byte. A segment file
/// that begins with this is **not media** — it is a 130-odd-byte stand-in for
/// media that lives somewhere else.
///
/// This module owns no LFS logic and gains none: the sync crate decides what
/// is stored as a pointer, when it is hydrated and when it is released.
/// Recording only has to be able to tell a stand-in apart from a recording,
/// because on a clone that keeps pointers every question this module asks of
/// the filesystem — how big is this segment, does it hold a playable `moov` —
/// gets an answer about the stand-in and none about the media.
const LFS_POINTER_FIRST_LINE: &[u8] = b"version https://git-lfs.github.com/spec/v1";

/// How much of a candidate is read to classify it. A pointer is three short
/// lines (version, `oid sha256:…`, `size …`); 512 bytes covers every legal one
/// with room to spare, and reading a fixed small head costs the same whether
/// the file is 130 bytes or two gigabytes.
const LFS_POINTER_PROBE_BYTES: usize = 512;

/// The size of the media a git-LFS pointer stands in for, or `None` when the
/// file is not a pointer (the ordinary case: real media, and every file on the
/// machine that recorded it).
///
/// **Why the pointer's own `size` line is the right answer.** A pointer is a
/// complete description of the media it replaces — oid and length — so on a
/// clone that stores pointers the true byte count is *present*, just not in
/// `metadata().len()`. Reading it is what lets a manifest stay truthful about
/// a recording whose bytes this machine does not hold, instead of recording
/// the stand-in's 134 bytes as the size of a 799 MB capture (the field defect
/// this closes: DW-256).
///
/// Total and cheap: an unreadable file, a short read, a missing or unparseable
/// `size` line all yield `None`, which lands the caller on the ordinary
/// filesystem answer. No allocation beyond the fixed probe buffer.
pub(crate) fn lfs_pointer_media_size(path: &Path) -> Option<u64> {
    use std::io::Read as _;

    let mut head = [0u8; LFS_POINTER_PROBE_BYTES];
    let mut file = std::fs::File::open(path).ok()?;
    let read = file.read(&mut head).ok()?;
    let head = head.get(..read)?;
    if !head.starts_with(LFS_POINTER_FIRST_LINE) {
        return None;
    }
    // `size <decimal>` on its own line. Parsed from the probe only, so a
    // pointer whose (illegally long) key list pushed `size` past the probe
    // reads as "not a pointer" rather than as a wrong number.
    std::str::from_utf8(head)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("size "))
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// The persisted `status` of a session manifest (Story 17.2). Lowercase on the
/// wire: `"recording" | "finalized" | "recovered" | "failed"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestStatus {
    /// The session is (or was, if the app died) live — every non-terminal state.
    Recording,
    /// Terminal — the session finalized cleanly.
    Finalized,
    /// Terminal — a partial recording was salvaged.
    Recovered,
    /// Terminal — the session failed.
    Failed,
}

impl ManifestStatus {
    /// Map a [`SessionState`] to the persisted status: every non-terminal state
    /// is `"recording"`; the three terminals map to their own status.
    pub fn from_state(state: SessionState) -> Self {
        match state {
            SessionState::Finalized => Self::Finalized,
            SessionState::Recovered => Self::Recovered,
            SessionState::Failed => Self::Failed,
            SessionState::Idle
            | SessionState::Preflight
            | SessionState::Recording
            | SessionState::Rotating
            | SessionState::Paused
            | SessionState::Stopping => Self::Recording,
        }
    }
}

/// One segment in the manifest's ledger (Story 17.2). `file` is the segment's
/// **basename** (relative to the session folder) so the manifest stays portable
/// and self-describing.
// (No `Eq`: the Story 17.4 PTS bounds are `f64` seconds.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentEntry {
    /// The zero-based segment index (from `segmentClosed` live, or the
    /// filename's trailing numeric run at reconcile).
    pub index: u32,
    /// The segment file's basename, e.g. `"screen-0003.mov"`.
    pub file: String,
    /// The segment size in bytes. The terminal reconcile always takes this from
    /// `fs::metadata` — disk is authoritative, never a stale event-fed value.
    pub bytes: u64,
    /// The track the segment belongs to (`"screen"` throughout Epic 17).
    pub track: String,
    /// The segment's first appended video sample's PTS in **original
    /// capture-clock seconds** (Story 17.4, NFR-22) — known only at capture
    /// time (the muxer rebases each file's timeline to 0), so missing bounds
    /// (older sidecar, recovered sessions) are persisted as `null`, never
    /// invented. `#[serde(default)]` keeps pre-17.4 manifests parseable.
    #[serde(default)]
    pub pts_start: Option<f64>,
    /// The segment's last appended video sample's PTS in original
    /// capture-clock seconds, `null` when unknown.
    #[serde(default)]
    pub pts_end: Option<f64>,
}

/// What the session captures (Story 17.2 → 19.1). `kind` is `"display"` or
/// `"application"`; the other fields are populated per kind (`display_id` for a
/// display, `bundle_id`+`pid` for an application) and serialized only when
/// present, so a display manifest stays byte-compatible with pre-19.1 readers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTarget {
    /// The target kind — `"display"` or `"application"` (Story 19.1).
    pub kind: String,
    /// The captured display id, or `None` for the main display / an application
    /// target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<u32>,
    /// The captured application's bundle identifier (Story 19.1), or `None` for
    /// a display target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// The captured application's process id (Story 19.1), or `None` for a
    /// display target. Informational — the manifest records what was targeted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
}

impl CaptureTarget {
    /// A display capture target (`None` = the main display).
    pub fn display(display_id: Option<u32>) -> Self {
        Self {
            kind: "display".to_owned(),
            display_id,
            bundle_id: None,
            pid: None,
        }
    }

    /// A single-application capture target (Story 19.1) — the exclusionary
    /// app-scoped capture the manifest records.
    pub fn application(bundle_id: String, pid: i32) -> Self {
        Self {
            kind: "application".to_owned(),
            display_id: None,
            bundle_id: Some(bundle_id),
            pid: Some(pid),
        }
    }

    /// An audio-only capture target (Story 21.3): no video track at all —
    /// system audio and/or the microphone into `audio-####.m4a` segments.
    pub fn audio_only() -> Self {
        Self {
            kind: "audioOnly".to_owned(),
            display_id: None,
            bundle_id: None,
            pid: None,
        }
    }
}

/// Which device tracks the session records (Story 17.2 → 20.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDevices {
    /// Whether the system-audio AAC track is recorded.
    pub system_audio: bool,
    /// Whether a microphone track is recorded (live since Story 19.3).
    pub microphone: bool,
    /// Whether the separate `camera-####.mov` camera files are recorded
    /// (live since Story 20.1; `false` while the Webcam switch is off).
    pub camera: bool,
}

/// The per-session `manifest.json` plus the folder it lives in (Story 17.2,
/// FR-71, AD-33) — the segment ledger that makes a session self-describing.
///
/// Serialized shape (camelCase; see the story's Design Notes):
/// `{ version, session, status, captureTarget, devices, segments }`, plus the
/// optional `meta` block — whose own optional `sessionId` (Story 40.3) is the
/// session's stable identity, while `session` stays the folder's basename, a
/// label. The folder path is runtime-only (`#[serde(skip)]`) — the manifest
/// never persists an absolute path, keeping it portable.
// (No `Eq`: the segment ledger carries `f64` PTS bounds since Story 17.4.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionManifest {
    /// The manifest schema version ([`MANIFEST_VERSION`]).
    pub version: u32,
    /// The session folder's basename, e.g. `"keeper-rec 2026-07-17 14.23.45"`.
    pub session: String,
    /// The persisted session status.
    pub status: ManifestStatus,
    /// What the session captures.
    pub capture_target: CaptureTarget,
    /// Which device tracks are recorded.
    pub devices: SessionDevices,
    /// The segment ledger — a live event-fed view during recording, rebuilt
    /// authoritatively from disk at every terminal.
    pub segments: Vec<SegmentEntry>,
    /// Optional user-supplied session metadata (Story 21.5): who/what this
    /// recording is about. Local-only — never uploaded anywhere.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub meta: Option<SessionMeta>,
    /// Wall-clock session start, ISO-8601 with UTC offset (Story 21.5).
    /// Host-clock PTS bounds stay authoritative for continuity; this is the
    /// human-facing "when". Absent in pre-21.5 manifests (tolerated on read).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at: Option<String>,
    /// Wall-clock session end, written at every terminal reconcile.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ended_at: Option<String>,
    /// For how many seconds of it the microphone sent nothing but zeros, where it did: the
    /// person's voice is missing from them. Written at the end, and additive
    /// ([`MANIFEST_VERSION`] stays 1).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub microphone_silent_seconds: Option<u64>,
    /// What another program's `recording.json` says, when the session is one made
    /// elsewhere (D-66); `None` for a folder with a manifest. Runtime-only.
    #[serde(skip)]
    outside: Option<Box<outside::Outside>>,
    /// The absolute session folder path (runtime-only, never serialized).
    #[serde(skip)]
    folder: PathBuf,
}

/// Per-session metadata (Story 21.5) — every field optional, absent ones
/// omitted from the serialized manifest. All of it is user-supplied free text
/// EXCEPT [`Self::session_id`], which the shell mints and nothing edits.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    /// The session's immutable identity (Story 40.3): `<device ULID>-<session
    /// ULID>`, both Crockford (uppercase alphanumeric, `-`-free), so a split on
    /// the single `-` recovers the device that made the recording.
    ///
    /// Minted shell-side — a ULID reads the clock and this module is clock-free
    /// — and never rewritten afterwards. It is the session's handle precisely
    /// because the folder name is not one: a retitle (Story 40.4) moves the
    /// folder and leaves this byte-identical, and Story 42's archive rows are
    /// keyed on it.
    ///
    /// Optional and additive on the wire ([`MANIFEST_VERSION`] stays 1): a
    /// manifest written before this story still loads, and still recovers.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session_id: Option<String>,
    /// A human title for the session (also drives the folder name host-side).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    /// Who the conversation/recording is with.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub participants: Option<String>,
    /// Which program/session this is (free-form note).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
    /// Free-form tags (Story 22.3) — comma-separated in the UI, a list here.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tags: Option<Vec<String>>,
    /// Repeatable custom name/value pairs (Story 22.3).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub custom: Option<Vec<SessionMetaField>>,
    /// The note whose media block started this session (story 88.9). Set by
    /// the shell at start, never by the form: the note is tagged while it
    /// records, and names this session in that block. Named apart from
    /// [`Self::note`], which is the user's free text.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub linked_note: Option<LinkedNote>,
    /// Its lock could not be made ([`crate::session_lock`]): nothing but the quiet of its
    /// files says that nobody writes it any more. Set by the shell at start.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unlocked: bool,
}

/// Where a session started from a note came from (story 88.9). Relative to
/// its vault, never absolute: the manifest syncs (FR-145).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedNote {
    /// The synced folder whose vault holds the note.
    pub profile_id: String,
    /// The note, relative to its vault.
    pub path: String,
}

/// One custom name/value metadata pair (Story 22.3) — both free text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetaField {
    /// The field's user-chosen name.
    pub name: String,
    /// The field's value.
    pub value: String,
}

/// The "Next session" form as it crosses the wire, from either surface that
/// collects it (Story 21.5's pre-Start card, Story 45.19's editor on the
/// finished session).
///
/// Every field is the raw text the user typed. Nothing here has been trimmed,
/// split or dropped yet: that is [`SessionMeta::from_input`]'s job, and the
/// whole reason this type exists is so the two surfaces cannot answer "is this
/// field empty" or "where does one tag end" differently. Before Story 45.19 the
/// answer lived inline in `recording_start`, which meant an edit path had
/// nowhere to get it from except a second copy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionMetaInput<'a> {
    /// The human title, as typed.
    pub title: Option<&'a str>,
    /// Who the recording is with, as typed.
    pub participants: Option<&'a str>,
    /// The program/session note, as typed.
    pub note: Option<&'a str>,
    /// The tag field as ONE comma-separated line, exactly as typed (Story
    /// 42.5). Not a list: [`keeper_notes::tags::split_list`] is the single
    /// tokenisation, and a caller that split it first would be a second one.
    pub tags: Option<&'a str>,
    /// The repeatable custom rows, as typed.
    pub custom: &'a [SessionMetaField],
}

/// Trim, and treat all-whitespace as absent.
///
/// The emptiness rule for every free-text meta field, in one place: "the user
/// left this blank" has exactly one representation in a manifest — the absent
/// key — so a field of spaces can never serialize as `""` and make an untouched
/// field look answered.
fn clean_field(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl SessionMeta {
    /// Build the metadata block one form submission means (Story 21.5, 22.3,
    /// 42.5; extracted here by Story 45.19).
    ///
    /// `session_id` is threaded rather than derived because this module is
    /// clock-free and a ULID reads the clock: the shell mints it at start and
    /// carries the SAME one through every later edit. Passing `None` on an edit
    /// would silently orphan the session from Story 42's archive rows, which are
    /// keyed on it — so the edit path reads the existing id back out of the
    /// manifest and hands it here.
    ///
    /// The rules, all of which used to live inline in `recording_start`:
    /// free text is trimmed and blank means absent ([`clean_field`]); the tag
    /// line is tokenised once by [`keeper_notes::tags::split_list`], which keeps
    /// the tokens verbatim so the manifest still says what the user typed; a
    /// custom row needs a NAME (a blank value is legal — "Ticket:" with nothing
    /// after it is a row the user is still filling in, a nameless row is one
    /// nobody can read); and an empty list is absent rather than `[]`.
    pub fn from_input(session_id: Option<String>, input: &SessionMetaInput<'_>) -> Self {
        let tags = input
            .tags
            .map(keeper_notes::tags::split_list)
            .filter(|list| !list.is_empty());
        let custom: Vec<SessionMetaField> = input
            .custom
            .iter()
            .filter(|field| !field.name.trim().is_empty())
            .map(|field| SessionMetaField {
                name: field.name.trim().to_owned(),
                value: field.value.trim().to_owned(),
            })
            .collect();
        Self {
            session_id,
            title: clean_field(input.title),
            participants: clean_field(input.participants),
            note: clean_field(input.note),
            tags,
            custom: (!custom.is_empty()).then_some(custom),
            linked_note: None,
            unlocked: false,
        }
    }

    /// The tag list rendered back into the ONE comma-separated line the form
    /// field holds (Story 45.19).
    ///
    /// The inverse of the [`keeper_notes::tags::split_list`] this block was
    /// built with, and it lives here for the same reason that split does: the
    /// separator is one decision, and a frontend that joined with `","` while
    /// Rust split on `", "` would grow a leading space on every tag each time
    /// the editor was opened and saved.
    pub fn tags_line(&self) -> String {
        self.tags.as_deref().unwrap_or_default().join(", ")
    }

    /// This block as the "Next session" form holds it (Story 45.19).
    ///
    /// Absent becomes `""` HERE, once, rather than at each of the surfaces that
    /// render the form: a form field has one empty state, and two of them —
    /// `null` and `""` — is how a `?? ""` ends up sprinkled through a component
    /// tree and how one of them ends up missing.
    pub fn to_form_vm(&self) -> keeper_core::vm::RecordingSessionMetaVm {
        keeper_core::vm::RecordingSessionMetaVm {
            title: self.title.clone().unwrap_or_default(),
            participants: self.participants.clone().unwrap_or_default(),
            note: self.note.clone().unwrap_or_default(),
            tags: self.tags_line(),
            custom: self
                .custom
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|field| keeper_core::vm::RecordingSessionMetaFieldVm {
                    name: field.name.clone(),
                    value: field.value.clone(),
                })
                .collect(),
        }
    }
}

/// Build a secret-free [`RecordingError::ManifestIo`]: the failing operation name
/// plus the `io::Error` display only — never a filesystem path.
fn manifest_io(operation: &str, error: &std::io::Error) -> RecordingError {
    RecordingError::ManifestIo(format!("{operation}: {error}"))
}

/// Write `folder/name` through the sibling `.<name>.tmp` and a rename, so a reader
/// never sees half of it, and leave no temp file behind when a step fails. It is on the
/// disk, name and all, once this answers: a power cut right after a recording was
/// finished finds it finished.
fn write_beside(folder: &Path, name: &str, bytes: &[u8]) -> Result<(), RecordingError> {
    use std::io::Write as _;
    let tmp = folder.join(format!(".{name}.tmp"));
    let step = |operation: &'static str, done: std::io::Result<()>| {
        done.map_err(|error| {
            // The temp may be there in part, or whole and never renamed.
            let _ = std::fs::remove_file(&tmp);
            manifest_io(operation, &error)
        })
    };
    let written = std::fs::File::create(&tmp).and_then(|mut file| {
        cut_here();
        file.write_all(bytes)?;
        cut_here();
        file.sync_all()
    });
    step("write manifest temp file", written)?;
    cut_here();
    let renamed = std::fs::rename(&tmp, folder.join(name));
    step("rename manifest into place", renamed)?;
    cut_here();
    step("sync the session folder", sync_folder(folder))?;
    cut_here();
    Ok(())
}

/// A place at which a test ends keeper, as a crash does: nothing after it happens.
#[cfg(not(test))]
fn cut_here() {}
#[cfg(test)]
use tests::cut_here;

/// The names in `folder` are on the disk. Windows commits a name with its file and opens
/// no folder.
pub fn sync_folder(folder: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

impl SessionManifest {
    /// Create the session folder and its initial `recording` manifest (Story
    /// 17.2). The folder must **not** pre-exist — `fs::create_dir` fails on an
    /// existing directory, so a prior session's folder is never adopted. That
    /// refusal is reported as [`RecordingError::SessionFolderExists`], which the
    /// caller acts on: since Story 40.3 `recording_start` re-renders its path
    /// template with the next `{seq}` ordinal and calls again, rather than
    /// disambiguating a name up front. Missing *parent* directories (e.g.
    /// `~/Movies/keeper`, or a nesting template's `2026/`) are created. Any
    /// other fs failure surfaces as [`RecordingError::ManifestIo`].
    pub fn create(
        folder: PathBuf,
        capture_target: CaptureTarget,
        devices: SessionDevices,
    ) -> Result<Self, RecordingError> {
        Self::create_with_meta(folder, capture_target, devices, None, None)
    }

    /// [`Self::create`] plus the optional user meta and the wall-clock start
    /// stamp (Story 21.5). `started_at` is host-supplied (ISO-8601 with
    /// offset) so this platform-free module never touches a clock.
    pub fn create_with_meta(
        folder: PathBuf,
        capture_target: CaptureTarget,
        devices: SessionDevices,
        meta: Option<SessionMeta>,
        started_at: Option<String>,
    ) -> Result<Self, RecordingError> {
        if let Some(parent) = folder.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| manifest_io("create session base directory", &e))?;
        }
        // `create_dir` (NOT `create_dir_all`) — an already-existing session
        // folder is an error, never silently reused (same-second restart guard).
        // `AlreadyExists` is the caller's retry signal, so it is typed here
        // rather than left for the caller to recognise in an io message.
        std::fs::create_dir(&folder).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => RecordingError::SessionFolderExists,
            _ => manifest_io("create session folder", &e),
        })?;
        let session = folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let manifest = Self {
            version: MANIFEST_VERSION,
            session,
            status: ManifestStatus::Recording,
            capture_target,
            devices,
            segments: Vec::new(),
            meta,
            started_at,
            ended_at: None,
            microphone_silent_seconds: None,
            outside: None,
            folder,
        };
        manifest.write()?;
        Ok(manifest)
    }

    /// Stamp the wall-clock session end (Story 21.5) — the caller supplies the
    /// ISO-8601 instant and then [`Self::write`]s (typically alongside the
    /// terminal status + reconcile).
    pub fn set_ended_at(&mut self, ended_at: String) {
        self.ended_at = Some(ended_at);
    }

    /// The absolute session folder path this manifest lives in.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// What makes this a session from elsewhere; `None` for keeper's own.
    pub fn outside(&self) -> Option<&outside::Outside> {
        self.outside.as_deref()
    }

    /// Set (or clear) the user's title for this session (Story 40.4) — the
    /// caller then [`Self::write`]s.
    ///
    /// **This method is the seam that keeps two facts apart.** The title is a
    /// label the user owns and may change as often as they like; the identity
    /// is [`SessionMeta::session_id`], minted once and never rewritten. A
    /// retitle therefore touches `meta.title` and nothing else — most
    /// pointedly not `session_id`, which Story 42's archive rows are keyed on.
    ///
    /// The title is trimmed, and a title that is empty (or all whitespace)
    /// clears it, exactly as `None` does: "untitled" has one representation,
    /// the absent field, so the folder a cleared session re-renders to is the
    /// same folder an untitled one would have got. A pre-40.3 manifest carries
    /// no `meta` block at all; rather than drop the title on the floor, one is
    /// minted to hold it — but only for a title worth holding, so clearing a
    /// never-titled session still serializes no empty `meta` object.
    pub fn retitle(&mut self, title: Option<String>) {
        let title = title
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty());
        if let Some(meta) = &mut self.meta {
            meta.title = title;
        } else if title.is_some() {
            self.meta = Some(SessionMeta {
                title,
                ..SessionMeta::default()
            });
        }
    }

    /// Rewrite everything the "Next session" form holds EXCEPT the title, on a
    /// session that has already finished (Story 45.19) — the caller then
    /// [`Self::write`]s.
    ///
    /// **The title is not here on purpose.** Setting a title MOVES the session
    /// on disk (Story 40.4 re-renders the path template and renames the
    /// folder), which is a filesystem decision this clock-free, root-free
    /// module cannot make; [`Self::retitle`] is its seam and the shell drives
    /// the move around it. Participants, note, tags and custom rows move
    /// nothing, so they are a plain rewrite of the block.
    ///
    /// **The identity is carried, never re-minted.** `meta.session_id` is what
    /// Story 42's archive rows, the note stub's `session:` line and the
    /// recovery latch are all keyed on, so an edit that dropped it would
    /// detach the session from every one of them at once — silently, because
    /// each of those looks up by id and simply finds nothing. It is read out of
    /// the block being replaced and put straight back.
    ///
    /// A pre-40.3 manifest carries no `meta` block at all. One is minted only
    /// when the edit actually says something, so clearing every field on a
    /// session that never had metadata still serializes no empty `meta` object
    /// — the same rule [`Self::retitle`] follows, for the same reason.
    pub fn edit_details(&mut self, input: &SessionMetaInput<'_>) {
        // The title comes from the block, not from `input`: this method is not
        // allowed to change it, and reading it back is what keeps a details
        // edit from clearing a title the folder name is derived from.
        let title = self.meta.as_ref().and_then(|meta| meta.title.clone());
        let session_id = self.meta.as_ref().and_then(|meta| meta.session_id.clone());
        // Like the identity, the note a session was started from is not the
        // form's to change.
        let linked_note = self.meta.as_ref().and_then(|meta| meta.linked_note.clone());
        let unlocked = self.meta.as_ref().is_some_and(|meta| meta.unlocked);
        let edited = SessionMeta {
            title,
            linked_note,
            unlocked,
            ..SessionMeta::from_input(session_id, input)
        };
        if self.meta.is_some() || edited != SessionMeta::default() {
            self.meta = Some(edited);
        }
    }

    /// Point this manifest at a folder it has been moved to (Story 40.4): the
    /// runtime-only `#[serde(skip)]` path, so a subsequent [`Self::write`] or
    /// [`Self::reconcile_from_dir`] operates on the new location rather than
    /// the vacated one, **and** the persisted [`Self::session`] label, which is
    /// the folder's basename.
    ///
    /// **`session` is a LABEL, not the identity.** It is set once at create
    /// ([`Self::create_with_meta`]), rewritten HERE, and nowhere else in the
    /// tree — because a retitle is the only thing that legitimately moves a
    /// session, so this is the only place the basename can go stale. The thing
    /// that must *not* move is [`SessionMeta::session_id`], and this method
    /// never reads it.
    pub fn rebind_folder(&mut self, folder: PathBuf) {
        // Derived the same way `create_with_meta` derives it, so a moved
        // session's label is byte-identical to a fresh start's at that path.
        self.session = folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.folder = folder;
    }

    /// Append one segment to the ledger — the **live** incremental view an
    /// external reader sees during recording. The event-fed list can be
    /// incomplete or wrong (a suppressed `segmentClosed`, a `bytes` fallback);
    /// the terminal [`Self::reconcile_from_dir`] discards and rebuilds it.
    pub fn record_segment(&mut self, entry: SegmentEntry) {
        self.segments.push(entry);
    }

    /// The session's identity, where it has one ([`SessionMeta::session_id`]).
    pub fn session_id(&self) -> Option<&str> {
        self.meta.as_ref()?.session_id.as_deref()
    }

    /// The number of **main-track** segments in the ledger (Story 20.3, FR-71) —
    /// the authoritative "Saved N segments" count: the screen's, or an audio-only
    /// session's audio. Leaves the camera out, so a camera-track segment (Story
    /// 20.1) never inflates the count and, in a rotation, screen == camera so
    /// screen is authoritative.
    /// Read straight off the manifest, which the terminal
    /// [`Self::reconcile_from_dir`] rebuilds from the on-disk `.mov` files
    /// (including the final never-closed segment) — never the live
    /// `segments_closed` rotation counter, which is 0 for a single-segment
    /// session and track-agnostic.
    pub fn screen_segment_count(&self) -> u32 {
        self.segments
            .iter()
            .filter(|segment| segment.track != "camera")
            .count() as u32
    }

    /// The total on-disk bytes across **all** segments (Story 20.3) — screen and
    /// camera tracks summed — for the completion/recovery card's `{size}` line.
    /// The manifest's `bytes` are `fs::metadata`-authoritative at every terminal.
    pub fn total_bytes(&self) -> u64 {
        self.segments.iter().map(|segment| segment.bytes).sum()
    }

    /// Atomically (re)write `manifest.json`: serialize, write the sibling
    /// `.manifest.json.tmp` in the **same** folder, then `fs::rename` it over
    /// `manifest.json` (same-directory rename → atomic on APFS). An external
    /// reader polling the file sees the pre- or post-update manifest, never a
    /// torn one. A failure surfaces as [`RecordingError::ManifestIo`] and
    /// leaves the prior manifest intact (the rename never happened).
    ///
    /// **Neither failure leaves the temp file behind.** A full or failing disk
    /// aborts `fs::write` itself, mid-file, and the partial dotfile that leaves
    /// is load-bearing: Story 40.3's failed-start unwind removes the session
    /// folder with `remove_dir`, never `remove_dir_all`, so any residue makes
    /// the unwind a no-op and strands both the leaf and the directories the
    /// template nested it under. So the temp is cleaned on BOTH branches, and
    /// best-effort on each: the error the caller sees is always the write's or
    /// the rename's, never the removal's.
    ///
    /// A session from elsewhere has no manifest and gets none: its title goes into
    /// its own document ([`outside`]).
    pub fn write(&self) -> Result<(), RecordingError> {
        if self.outside.is_some() {
            return outside::write(self);
        }
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| RecordingError::ManifestIo(format!("serialize manifest: {e}")))?;
        write_beside(&self.folder, "manifest.json", &json)
    }

    /// Rebuild the segment ledger **entirely from the on-disk `.mov` files** —
    /// run at *every* terminal (`finalized`, `recovered`, `failed`) before the
    /// final write. Disk is authoritative: the event-fed list is discarded, the
    /// index comes from each stem's trailing numeric run
    /// ([`segment_index_from_stem`]), and `bytes` always comes from
    /// `fs::metadata().len()` — never a stale/zero event-fed size. This lists
    /// the final segment (which has no `segmentClosed`), backfills a segment
    /// whose event a mid-rotation stop suppressed (DW-992), and repairs any
    /// wrong size. Best-effort per entry: a non-segment file (no numeric run),
    /// a non-file, or an unreadable entry is skipped with a `tracing::warn` —
    /// never aborting the terminal write. The result is sorted by
    /// `(index, file)` for determinism across equal indices. Only a failure to
    /// read the folder itself is an error.
    ///
    /// **PTS bounds survive the rebuild (Story 17.4, NFR-22).** Disk is the
    /// truth for everything disk can observe (`index`/`file`/`bytes`/`track`),
    /// but the host clock is the truth for time: the muxer rebases every
    /// segment file's own timeline to 0, so the original capture-clock
    /// `pts_start`/`pts_end` can NEVER be recovered from the `.mov` files.
    /// Each rebuilt entry therefore inherits the bounds the event-fed ledger
    /// already recorded for its `(track, index)` pair (`None` — persisted as
    /// `null` — when no prior entry exists: the final segment, a DW-992
    /// backfill, an older sidecar). Since Story 20.1 both `screen-####` and
    /// `camera-####` files are ingested into the ONE segments vec,
    /// disambiguated by `track` (FR-73).
    ///
    /// **A `.partial` is never a ledger entry (Story 41.3).** The rebuild
    /// ingests only finished names, so a segment still being written — and a
    /// crash-orphaned one a recovery pass could not resolve — is skipped
    /// rather than committed at whatever length it happens to have reached.
    /// [`resolve_partial_segments`] runs BEFORE this on the recovery path and
    /// either renames a usable one onto its final name (so this sees an
    /// ordinary segment) or removes it (so this sees nothing).
    ///
    /// The answer is whether the ledger is whole. **An entry goes only where its file is
    /// known to be gone**: a segment that is listed and does not say its size stays with
    /// what was known of it, and so does all of the ledger where the folder does not list
    /// (then this is an error).
    pub fn reconcile_from_dir(&mut self) -> Result<bool, RecordingError> {
        let names = names_in(&self.folder).map_err(|e| manifest_io("read session folder", &e))?;
        let mut whole = true;
        // The only-capture-time-known bounds by (track, index). Keyed on the PAIR
        // (Story 20.1, FR-73): `screen-0000` and `camera-0000` share an index by
        // design, so an index-only key would let one track's bounds clobber
        // the other's.
        let known: std::collections::HashMap<(String, u32), SegmentEntry> =
            std::mem::take(&mut self.segments)
                .into_iter()
                .map(|entry| ((entry.track.clone(), entry.index), entry))
                .collect();
        let mut segments: Vec<SegmentEntry> = Vec::new();
        for file in names.iter().filter_map(|name| name.to_str()) {
            // Only a name exactly as the recorders give it is an authoritative entry: a
            // `.partial` (Story 41.3: committing an in-progress segment at whatever length
            // it reached is exactly the corrupt-forever entry the suffix exists to
            // prevent) and a stray `*.mov` are none.
            let Some((track, index)) = session_segment_identity(file) else {
                continue;
            };
            let path = self.folder.join(file);
            let known = known.get(&(track.to_owned(), index));
            // `fs::metadata` (follows symlinks) — the authoritative size of the
            // real file.
            let bytes = match size_of(&path) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    tracing::warn!("manifest reconcile: skipping an entry that is no file");
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    tracing::warn!(%error, "manifest reconcile: a segment does not read");
                    whole = false;
                    segments.extend(known.filter(|entry| entry.file == file).cloned());
                    continue;
                }
            };
            segments.push(SegmentEntry {
                index,
                file: file.to_owned(),
                // Disk is authoritative about size — but on a clone that stores
                // this segment as a git-LFS pointer, `metadata().len()` is the
                // stand-in's length, not the capture's. The pointer carries the
                // real number, so prefer it and leave the manifest true on every
                // machine the folder reaches. Measured field damage without this:
                // a synced session whose four segments (799 MB … 1.9 GB) were
                // rewritten to 134 and 135 bytes, then committed (DW-256).
                bytes: lfs_pointer_media_size(&path).unwrap_or(bytes),
                track: track.to_owned(),
                pts_start: known.and_then(|entry| entry.pts_start),
                pts_end: known.and_then(|entry| entry.pts_end),
            });
        }
        // Deterministic order even across equal indices (two tracks of one moment) — sort
        // by (index, file), both compared.
        segments.sort_by(|a, b| (a.index, a.file.as_str()).cmp(&(b.index, b.file.as_str())));
        whole &= self.settle_kinds(&mut segments);
        self.segments = segments;
        Ok(whole)
    }

    /// One segment has one entry. No recorder writes it in two kinds of file; where
    /// somebody put a second one there, the entry is of the one that plays, and `false` is
    /// answered where both do: nobody can say then which of them it is.
    fn settle_kinds(&self, segments: &mut Vec<SegmentEntry>) -> bool {
        let mut settled = true;
        let mut kept = Vec::<SegmentEntry>::with_capacity(segments.len());
        for entry in segments.drain(..) {
            let same =
                |one: &&mut SegmentEntry| (&one.track, one.index) == (&entry.track, entry.index);
            let Some(other) = kept.iter_mut().find(same) else {
                kept.push(entry);
                continue;
            };
            let both = [&*other, &entry].map(|one| plays(&self.folder.join(&one.file)));
            if both == [true, true] {
                tracing::warn!(
                    index = entry.index,
                    track = entry.track,
                    "two files of different kinds are the same segment; both are kept, and the session stays unfinished"
                );
                settled = false;
            } else if both[1] {
                *other = entry;
            }
        }
        *segments = kept;
        settled
    }

    /// Load a session's `manifest.json` from `folder` (Story 17.3). Read
    /// `folder/manifest.json`, deserialize it, and re-bind the runtime-only
    /// `#[serde(skip)]` folder field to `folder` (the persisted manifest never
    /// carries an absolute path — the caller supplies it, so a subsequent
    /// [`Self::reconcile_from_dir`]/[`Self::write`] operates on the right
    /// path). Any fs read or parse failure surfaces as a secret-free
    /// [`RecordingError::ManifestIo`] (the message names the failing operation
    /// only — never the folder path or any captured-media path), mirroring the
    /// write-side discipline.
    ///
    /// A folder without a manifest is a session too when another program's
    /// `recording.json` says so ([`outside`], D-66).
    pub fn load(folder: &Path) -> Result<Self, RecordingError> {
        let raw = match std::fs::read_to_string(folder.join("manifest.json")) {
            Ok(raw) => raw,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    if let Some(session) = outside::read(folder)? {
                        return Ok(session);
                    }
                }
                return Err(manifest_io("read session manifest", &e));
            }
        };
        let mut manifest: Self = serde_json::from_str(&raw)
            .map_err(|e| RecordingError::ManifestIo(format!("parse session manifest: {e}")))?;
        manifest.folder = folder.to_path_buf();
        Ok(manifest)
    }
}

/// How deep below the destination root a recovery walk descends, counted in
/// path components (an immediate child of the root is depth 1). A session
/// folder at depth 8 is still recovered; nothing below it is even read.
///
/// **This number is what makes a session reachable at all.** Both walks stop
/// here — the salvage pass in [`recover_orphaned_sessions`], which MARKS a
/// crashed session `recovered`, and the shell's scan that SURFACES it as a
/// card — so a session written deeper than this is one a crash makes invisible
/// forever, no matter how intact its folder is. That is why
/// [`PathTemplate::parse`](path_template::PathTemplate::parse) refuses a
/// template with more folders than this rather than letting the user record
/// somewhere recovery cannot follow: one cap, imported by everything that has
/// to agree with it, instead of three that can drift.
///
/// The cap exists because the destination root is a folder the USER chose — it
/// may be the whole Movies library, or a sync mount with a hundred thousand
/// files under it — and a startup pass must cost a bounded number of `read_dir`
/// calls. Eight is well past any template's nesting (the deepest plausible one
/// is `{yyyy}/{mm}/{dd}/…`) and far short of a tree worth crawling.
pub use keeper_core::error::RECORDING_RECOVERY_MAX_DEPTH as RECOVERY_MAX_DEPTH;

/// How many directories that are NOT recordings one recovery walk examines
/// before it stops and returns what it has already found.
///
/// Depth bounds how *deep* a walk goes, never how *wide*: eight levels of a
/// destination root that happens to be a Photos library, an iCloud Drive, or a
/// home directory is an unbounded number of `read_dir` and `stat` calls. And
/// this pass is not only a startup pass — [`recover_orphaned_sessions`] also
/// runs on the user's **Record click**, before capture begins, so an unbounded
/// crawl is a Record button that hangs on a folder the user is perfectly
/// entitled to have chosen.
///
/// Tripping it is not an error: the walk logs once and returns the sessions it
/// found, which is strictly better than the nothing an aborted pass would
/// return. Four thousand directories that hold no recording is far more than a
/// recordings root nests them in, and a fraction of a second of `stat` calls.
///
/// **A recording spends nothing.** A folder whose `manifest.json` loads, or
/// that holds a finished recording from elsewhere, is what the walk is for, and
/// a device worn all day adds some thirty of them daily: counted, they would
/// use the budget up within months, and the recordings left out would be the
/// newest ones.
pub const RECOVERY_MAX_VISITS: usize = 4096;

/// How many directories of any kind, recordings with them, one walk examines at
/// most: sixteen times [`RECOVERY_MAX_VISITS`], some five years of a device
/// worn all day. It keeps the walk on the Record click bounded whatever a root
/// holds.
pub const RECOVERY_MAX_FOLDERS: usize = 65_536;

/// What one walk over a recordings root may still examine, for every walk alike:
/// this module's, the archive's rebuild and the recorder's scan.
pub struct WalkBudget {
    folders: usize,
    visits: usize,
}

impl WalkBudget {
    /// A walk that may examine `visits` directories that are no recording.
    pub fn new(visits: usize) -> Self {
        Self {
            folders: RECOVERY_MAX_FOLDERS,
            visits,
        }
    }

    /// Spends one directory of any kind, before anything of it is read.
    /// `false`: the walk is over.
    #[must_use]
    pub fn folder(&mut self) -> bool {
        spend(&mut self.folders)
    }

    /// Spends one directory that turned out to be no recording, before it is
    /// walked. `false`: the walk is over.
    #[must_use]
    pub fn visit(&mut self) -> bool {
        spend(&mut self.visits)
    }
}

fn spend(left: &mut usize) -> bool {
    let some = *left > 0;
    *left = left.saturating_sub(1);
    some
}

/// Scan `base_dir` for crash-orphaned sessions and recover each one (Story
/// 17.3, FR-73, AD-37; nested since Story 40.3) — a platform-free,
/// disk-authoritative, best-effort recovery pass. Returns the folders it marked
/// `recovered` (sorted, so the list is deterministic across `read_dir` orders
/// and platforms).
///
/// **The walk.** A session folder is no longer an immediate child of
/// `base_dir`: the default path template starts with `{yyyy}/`, so sessions
/// live at `<root>/2026/…`. The pass therefore walks descendants — iteratively,
/// with an explicit worklist, so a pathological tree cannot grow the stack —
/// under five guards:
///
/// - **Depth.** At most [`RECOVERY_MAX_DEPTH`] components below `base_dir`; a
///   directory at the cap is examined but never descended into, so the pass
///   costs a bounded number of `read_dir` calls on a root the user chose.
/// - **Visits.** At most [`RECOVERY_MAX_VISITS`] directories that are no
///   recording examined in one pass; the budget bounds a root that is *wide*
///   rather than deep, which depth alone cannot. Tripping it logs once at
///   `warn` and returns the sessions found so far — a truncated salvage, never
///   a failed one. [`RECOVERY_MAX_FOLDERS`] is the ceiling over all of them.
/// - **A session is a directory whose manifest LOADS.** The `manifest.json`
///   probe only nominates a candidate; [`SessionManifest::load`] decides. On a
///   load the directory IS the session: it is salvaged and never walked, so a
///   stray manifest a user copied inside one cannot surface as a second card.
///   On a failure — a truncated write, a hand-edited file, a stray
///   `manifest.json` in a year folder — it is logged and walked like any
///   ordinary directory, because a file that is not a manifest must never hide
///   every real session beneath it from salvage. A finished recording from
///   elsewhere ([`outside::read`]) is a recording too: nothing in it was
///   captured here, so there is nothing to salvage and nothing to walk.
/// - **Symlinks.** Skipped via the `DirEntry` file type, which does not follow
///   them (unlike an `is_dir()`-style probe). Recovery must never rewrite a
///   manifest outside the destination tree — and, walking recursively now, must
///   never follow a cycle back into itself.
/// - **Dot entries.** A name starting with `.` is skipped: `.Trash`,
///   `.Spotlight-V100` and friends are the OS's, not the user's recordings, and
///   a deleted session must stay deleted rather than be resurrected as a card.
///
/// For each session folder found, [`SessionManifest::load`] it; when its
/// `status` is still [`ManifestStatus::Recording`] AND its `version` is within
/// [`MANIFEST_VERSION`] AND `is_active` reports the folder inactive, resolve
/// the `.partial` the crash left mid-write ([`resolve_partial_segments`] —
/// finalised if its bytes are usable, removed if they are not, and the log
/// says which), rebuild the segment ledger from the on-disk `.mov` files
/// ([`SessionManifest::reconcile_from_dir`] — disk is authoritative, the stale
/// event-fed list is discarded, never a bare status flip), mark the manifest
/// [`ManifestStatus::Recovered`], and atomically rewrite ONLY `manifest.json`
/// ([`SessionManifest::write`] — no segment file is ever opened for write, so
/// recovery is remux-free even when it publishes one: the finalise is a
/// rename).
///
/// **The live-session guard.** An on-disk `status:"recording"` cannot by
/// itself distinguish a crashed orphan from a session that is *currently*
/// recording (a live session persists `recording` for its whole duration), so
/// the shell passes `asked` — a predicate over its reserved-live-folder
/// set. It is consulted **immediately before** the salvage write, and a
/// reserved folder is skipped untouched: recovery must never rewrite an active
/// session's manifest to `recovered` mid-capture. A bare `&dyn Fn` keeps this
/// module firewall-clean — no shell or Apple types cross the seam.
///
/// Best-effort and total: a missing `base_dir` is "no recordings yet" (silent
/// empty list); an unreadable directory is logged and contributes nothing; an
/// entry that is not a directory, is symlinked, is a dot entry, is past the
/// depth cap, is past the visit budget, is not `recording`, is a newer schema
/// version, is reserved live, or whose per-folder reconcile/write fails is
/// skipped (logged via `tracing`) — one bad entry NEVER aborts the walk, and
/// the pass never propagates an error or panics. Because a recovered manifest
/// is no longer `recording`, a second run is a no-op (idempotent).
///
/// Firewall-clean: `std::fs` + serde + the bare predicate only — no shell, no
/// Apple framework, no process API (enforced by
/// `tests::dependency_firewall_holds`).
pub fn recover_orphaned_sessions(base_dir: &Path, asked: Asked<'_>) -> Recovery {
    recover_orphaned_sessions_within(base_dir, asked, RECOVERY_MAX_VISITS)
}

/// What one walk came to, each list in the order of its paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub finished: Vec<PathBuf>,
    /// These are as unfinished as they were ([`Unfinished::Hindered`]).
    pub hindered: Vec<PathBuf>,
    /// These are written, or may be ([`Unfinished::Live`]).
    pub live: Vec<PathBuf>,
}

/// [`recover_orphaned_sessions`] with its visit budget as an argument, so the
/// budget's own behaviour can be proven against a tree of a dozen directories
/// rather than one of [`RECOVERY_MAX_VISITS`]. Every shipping caller goes
/// through the public entry point, which always passes the real budget.
fn recover_orphaned_sessions_within(
    base_dir: &Path,
    asked: Asked<'_>,
    max_visits: usize,
) -> Recovery {
    let mut recovered = Recovery::default();
    // Depth bounds a deep root; this bounds a wide one — the two guards are
    // independent, and a Photos library trips only this one.
    let mut budget = WalkBudget::new(max_visits);
    // An explicit worklist of (directory, its depth below `base_dir`) rather
    // than recursion: the depth rides along with each directory, and a deep
    // hand-made tree costs heap, never stack.
    let mut pending = vec![(base_dir.to_path_buf(), 0usize)];
    'walk: while let Some((dir, depth)) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            // A missing directory means "no recordings yet" (or a directory
            // that vanished mid-walk) — not even worth a warn.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(%error, "recovery: could not read a recordings directory (non-fatal)");
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "recovery: skipping unreadable directory entry");
                    continue;
                }
            };
            // `DirEntry::file_type` does not follow symlinks (and costs no
            // extra syscall on the platforms keeper ships on): a symlinked
            // entry — which `is_dir()`-style probes would follow — must never
            // be recovered or descended into, or the walk would leave the
            // destination tree, and could loop back into itself.
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    tracing::warn!(%error, "recovery: skipping entry with unreadable file type");
                    continue;
                }
            };
            if file_type.is_symlink() {
                tracing::debug!("recovery: skipping symlinked entry");
                continue;
            }
            // Only real directories can be (or contain) session folders; a
            // loose file is a stray.
            if !file_type.is_dir() {
                continue;
            }
            // A dot entry is the OS's bookkeeping (`.Trash`, `.Spotlight-V100`)
            // or a hidden folder the user deliberately tucked away — never a
            // tree recovery should resurrect cards from.
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if !budget.folder() {
                tracing::warn!(
                    budget = RECOVERY_MAX_FOLDERS,
                    recovered = recovered.finished.len(),
                    "recovery: stopping the walk at its folder ceiling; returning the sessions found so far"
                );
                break 'walk;
            }
            let folder = entry.path();
            // A `manifest.json` only NOMINATES a session; the load decides. A
            // truncated write, a hand-edited file, or a stray manifest dropped
            // into a year folder is not a session, and treating it as one — as
            // the probe alone did — made it a lid: every real session beneath
            // it stayed unwalked, unsalvaged and invisible, permanently. A
            // manifest that LOADS is a session, salvaged and never walked (so a
            // stray manifest a user copied inside one cannot surface as a
            // second card); one that does not is logged and descended into like
            // any ordinary directory.
            if folder.join("manifest.json").is_file() {
                match SessionManifest::load(&folder) {
                    Ok(manifest) => {
                        if manifest.status != ManifestStatus::Recording {
                            continue;
                        }
                        let id = manifest.session_id();
                        let looked = match HeldSession::open(&folder, id, &Writer::Ask(asked)) {
                            Ok(mut held) => held.finish(),
                            Err(why) => why,
                        };
                        match looked {
                            Unfinished::Finished => recovered.finished.push(folder),
                            Unfinished::Hindered => recovered.hindered.push(folder),
                            Unfinished::Live => recovered.live.push(folder),
                            Unfinished::Over | Unfinished::Elsewhere | Unfinished::Missing => {}
                        }
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "recovery: unreadable manifest; walking the directory instead of treating it as a session"
                        );
                    }
                }
            } else if matches!(outside::read(&folder), Ok(Some(_))) {
                // Finished elsewhere: nothing to salvage, nothing below it.
                continue;
            }
            // Not a recording, so it spends the budget: probing it and reading
            // it are the calls the budget exists to bound. Tripping it
            // truncates the pass rather than failing it — the sessions already
            // salvaged are salvaged, and the warn names the budget (never a
            // path: core messages carry none) so the log says which number to
            // raise.
            if !budget.visit() {
                tracing::warn!(
                    budget = max_visits,
                    recovered = recovered.finished.len(),
                    "recovery: stopping the walk at its visit budget; returning the sessions found so far"
                );
                break 'walk;
            }
            // Descend, unless its children would sit past the depth cap.
            if depth + 1 < RECOVERY_MAX_DEPTH {
                pending.push((folder, depth + 1));
            }
        }
    }
    // `read_dir` order is filesystem-defined; sort so the recovered list is
    // deterministic across runs and platforms.
    recovered.finished.sort();
    recovered.hindered.sort();
    recovered.live.sort();
    recovered
}

/// Whether any segment-shaped file in this session folder is a git-LFS
/// pointer rather than media — i.e. whether the recording arrived here by
/// sync instead of being captured here (DW-256).
///
/// **Any** pointer is enough: a session whose bytes are partly elsewhere was
/// not made on this machine, and every judgement recovery makes about such a
/// folder is a judgement about stand-ins. Only names this module already
/// treats as segments are considered, so an unrelated pointer sitting in the
/// folder (a sidecar PDF, an attachment) does not freeze the recovery of a
/// session that really did crash here.
///
/// Unreadable directory → `false`: the caller's next step reads the folder
/// too and fails there with a message, and refusing to salvage every session
/// because one `read_dir` blinked would be worse than the thing this guards.
fn folder_holds_pointer_segments(folder: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        // The finished name decides identity, `.partial` or not — the suffix
        // is exactly the case that must be caught before it is deleted.
        let (finished, _) = split_partial_suffix(name);
        session_segment_identity(finished).is_some() && lfs_pointer_media_size(&path).is_some()
    })
}

/// What became of a session that was not known to be finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfinished {
    /// It is finished now, by the rule for a crash.
    Finished,
    /// It had been finished: its manifest says so.
    Over,
    /// It records, or somebody finishes it just now.
    Live,
    /// It is not this machine's, or not this version's, to finish.
    Elsewhere,
    /// It is not where it was: removed, moved, or its drive is away.
    Missing,
    /// Something of it did not read, or could not be renamed or written. It is as
    /// unfinished as it was, and is to be tried again.
    Hindered,
}

/// What [`resolve_partial_segments`] did with one crash-orphaned `.partial`
/// (Story 41.3, FR-133).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartialSegmentOutcome {
    /// The file carried an initialised movie and at least one flushed
    /// fragment, so it was renamed onto its final name and is now an ordinary
    /// segment the rebuilt ledger carries.
    Finalized,
    /// The crash beat the writer's first fragment flush, so the file held no
    /// decodable media at all and was removed. Nothing was lost that any
    /// player could have opened.
    Discarded,
    /// It holds nothing but zeros, which is no segment: it stays under its `.partial`
    /// name, and holds its session up no longer.
    Kept,
    /// It did not read, its content could not be made out, another file could be the same
    /// segment, or it could not be renamed or removed. It stays as it is, to be tried
    /// again, and its session unfinished.
    Open,
}

/// One resolved `.partial` and which of the two things happened to it — the
/// value the recovery pass logs, and the one a test can assert on without
/// installing a `tracing` subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialSegmentRecovery {
    /// `"screen"`, `"camera"` or `"audio"` — the track its stem prefix names.
    pub track: &'static str,
    /// The segment index from the stem's trailing numeric run.
    pub index: u32,
    /// Finalised, or discarded.
    pub outcome: PartialSegmentOutcome,
}

/// Finalise-or-discard every `.partial` a crash left in one session folder
/// (Story 41.3, FR-133, AD-69) — the recovery half of the in-progress suffix.
/// Returns what happened to each, in `read_dir` order, so the caller logs one
/// honest line per file.
///
/// **Why either answer is right.** A segment is a fragmented movie: the writer
/// lays down `ftyp`, then its first ~4 s fragment as `mdat`+`moov`, then a
/// `mdat`+`moof` pair per flush, then a growing tail no index covers yet. The
/// `moov` box is the whole of the initialisation — with it every flushed
/// fragment plays as-is with no remux, and without it there is not a frame any
/// player can find. So a `.partial` holding a complete `moov` is genuinely a
/// finished-enough recording and is published under its final name; one
/// without is genuinely nothing and is removed rather than left as debris the
/// user has to interpret. The rename is the same atomic same-directory
/// operation the sidecar performs, so recovery stays remux-free: no segment
/// file is ever opened for write.
///
/// **Ownership is checked before anything is touched.** Only names exactly as the
/// recorders give them, `screen-####.mov` / `camera-####.mov` / `audio-####.m4a`
/// (`.ogg`), of a segment that is not there yet, are ours to rename or delete. An unrelated `x.partial` a user happens to keep in the
/// folder is left alone (it is excluded from sync, which is a nuisance; having
/// it silently deleted would be a betrayal).
///
/// Best-effort and total, like every other step of the recovery pass: an
/// unreadable folder or entry, a failed rename and a failed removal are each
/// logged and skipped — the bytes stay on disk and one bad file never aborts
/// the salvage that found it. A finished name that somehow already exists is
/// never overwritten.
fn resolve_partial_segments(folder: &Path) -> std::io::Result<Vec<PartialSegmentRecovery>> {
    let open = open_segments(folder)?;
    Ok(open.into_iter().flat_map(OpenSegment::resolve).collect())
}

/// One segment of a session that has a file under an in-progress name, and none that plays
/// under the very name this one takes.
struct OpenSegment {
    track: &'static str,
    index: u32,
    /// Each of its files in progress, with the name it takes once it is finished. More
    /// than one only where they are of different kinds.
    partials: Vec<(PathBuf, PathBuf)>,
    /// Whether a file has its finished name already: one that does not play, or one of
    /// another kind.
    has_finished: bool,
}

/// What of a file in progress is known, once it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Plays,
    /// It was read to its end, and nothing in it plays.
    Nothing,
    /// It is zeros to its end.
    Zeros,
    /// It did not read, or its content could not be made out.
    Unknown,
}

impl OpenSegment {
    /// Give the one file that plays its name, remove what holds nothing, and leave the
    /// rest: by what all of them hold together, because there is one segment to be had.
    fn resolve(self) -> Vec<PartialSegmentRecovery> {
        let (track, index) = (self.track, self.index);
        let verdicts: Vec<_> = self
            .partials
            .iter()
            .map(|(partial, finished)| {
                verdict(partial, finished).unwrap_or_else(|error| {
                    tracing::warn!(%error, index, track, "recovery: a partial segment does not read; it is kept");
                    Verdict::Unknown
                })
            })
            .collect();
        let are = |what: Verdict| verdicts.iter().filter(|one| **one == what).count();
        let plays = are(Verdict::Plays);
        // One is not published over another, nor beside one that may be the segment too.
        let conflict = plays > 0 && (plays > 1 || self.has_finished || are(Verdict::Unknown) > 0);
        if conflict {
            tracing::warn!(
                index,
                track,
                "recovery: more than one file could be this segment; all of them are kept, and its session stays unfinished"
            );
        }
        let resolved = |outcome| PartialSegmentRecovery {
            track,
            index,
            outcome,
        };
        let settle = |((partial, finished), verdict): (&(PathBuf, PathBuf), Verdict)| {
            if conflict {
                return resolved(PartialSegmentOutcome::Open);
            }
            let settled = settle(partial, finished, verdict).unwrap_or_else(|error| {
                tracing::warn!(%error, index, track, "recovery: a partial segment could not be renamed or removed; it is kept");
                PartialSegmentOutcome::Open
            });
            resolved(settled)
        };
        self.partials
            .iter()
            .zip(verdicts.iter().copied())
            .map(settle)
            .collect()
    }
}

/// What the file in progress `partial` holds, which is to be `finished`.
fn verdict(partial: &Path, finished: &Path) -> std::io::Result<Verdict> {
    // A pointer is not media, and "no playable `moov`" is the only thing
    // the probe below can conclude about one — so without this the
    // discard arm would delete a synced clone's stand-in for a segment
    // whose bytes exist on another machine, and commit the deletion
    // (DW-256). Recovery already refuses such a folder wholesale; this is
    // the same rule at the one irreversible call in the module, because
    // its caller is public and a future one will not know.
    if lfs_pointer_media_size(partial).is_some() {
        tracing::warn!("recovery: leaving a partial segment that is a pointer, not media");
        return Ok(Verdict::Unknown);
    }
    Ok(match probe_partial_segment(finished, partial)? {
        Probed::Plays => Verdict::Plays,
        Probed::Nothing => Verdict::Nothing,
        Probed::Foreign if holds_only_zeros(partial)? => Verdict::Zeros,
        Probed::Foreign => {
            tracing::warn!("recovery: the content of a partial segment cannot be made out");
            Verdict::Unknown
        }
    })
}

/// Do with a file in progress what its `verdict` says.
fn settle(
    partial: &Path,
    finished: &Path,
    verdict: Verdict,
) -> std::io::Result<PartialSegmentOutcome> {
    let outcome = match verdict {
        Verdict::Plays => {
            // Its bytes before its name, as the recorder does it: a power cut must
            // not leave a finished name with less in it than the partial had.
            if cfg!(unix) {
                std::fs::File::open(partial)?.sync_all()?;
            }
            // Same directory, same filesystem: a rename, never a copy. Whatever is
            // in the way there is no segment, or this one would not be here.
            if std::fs::symlink_metadata(finished).is_ok() {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            std::fs::rename(partial, finished)?;
            PartialSegmentOutcome::Finalized
        }
        // The one removal, and only of what was read to its end and holds nothing.
        Verdict::Nothing => {
            std::fs::remove_file(partial)?;
            PartialSegmentOutcome::Discarded
        }
        Verdict::Zeros => PartialSegmentOutcome::Kept,
        Verdict::Unknown => PartialSegmentOutcome::Open,
    };
    cut_here();
    Ok(outcome)
}

/// The size of the file at `path`; `None` where it is no plain file.
fn size_of(path: &Path) -> std::io::Result<Option<u64>> {
    #[cfg(test)]
    tests::a_size_may_fail()?;
    let metadata = std::fs::metadata(path)?;
    Ok(metadata.is_file().then_some(metadata.len()))
}

/// The names in `folder`, all of them or none.
fn names_in(folder: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    #[cfg(test)]
    tests::a_listing_may_break_off()?;
    std::fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

/// Every segment of the session in `folder` that is still open. Where a finished file plays,
/// one in progress that would take the same name is left as it is.
fn open_segments(folder: &Path) -> std::io::Result<Vec<OpenSegment>> {
    let names = names_in(folder)?;
    let mut files = std::collections::BTreeMap::<_, (Vec<PathBuf>, Vec<PathBuf>)>::new();
    for name in names.iter().filter_map(|name| name.to_str()) {
        let (finished, is_partial) = split_partial_suffix(name);
        let Some(segment) = session_segment_identity(finished) else {
            continue;
        };
        // A directory (or anything that is not a plain file) named like a
        // segment is not a segment.
        let path = folder.join(name);
        if std::fs::metadata(&path)?.is_file() {
            let (partials, done) = files.entry(segment).or_default();
            if is_partial { partials } else { done }.push(path);
        }
    }
    let mut open = Vec::new();
    for ((track, index), (partials, done)) in files {
        if partials.is_empty() {
            continue;
        }
        let mut named: Vec<_> = partials
            .into_iter()
            .map(|partial| {
                let finished = partial.with_extension("");
                (partial, finished)
            })
            .filter(|(_, finished)| !(done.contains(finished) && plays(finished)))
            .collect();
        if named.is_empty() {
            tracing::warn!(
                index,
                track,
                "recovery: leaving a partial segment whose finished one is there"
            );
            continue;
        }
        named.sort();
        open.push(OpenSegment {
            track,
            index,
            partials: named,
            has_finished: !done.is_empty(),
        });
    }
    Ok(open)
}

/// Whether the finished segment at `path` plays. One that does not read does not.
fn plays(path: &Path) -> bool {
    probe_partial_segment(path, path).is_ok_and(|probed| probed == Probed::Plays)
}

/// Whether the file is zeros to its end: a power cut kept its length and none of its
/// bytes.
fn holds_only_zeros(path: &Path) -> std::io::Result<bool> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut bytes = vec![0; 1 << 16];
    loop {
        match file.read(&mut bytes)? {
            0 => return Ok(true),
            read if bytes[..read].iter().any(|byte| *byte != 0) => return Ok(false),
            _ => {}
        }
    }
}

/// How many top-level boxes [`probe_partial_movie`] will walk before it
/// gives up. A real segment reaches its `moov` within the first handful; the
/// cap only bounds a file whose box chain is adversarial or absurd.
const MAX_SCANNED_BOXES: usize = 4096;

/// The top-level boxes that the recorders write.
const RECORDERS_BOXES: [[u8; 4]; 7] = [
    *b"ftyp", *b"wide", *b"free", *b"mdat", *b"moov", *b"moof", *b"mfra",
];

/// What a segment that nobody finished holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probed {
    /// Media a player can open.
    Plays,
    /// The beginning of a segment, without a moment any player could find.
    Nothing,
    /// Not what the recorder writes, as far as it was looked at.
    Foreign,
}

/// A read at `path`'s present place: `false` where the file ends before `bytes` are full.
fn fills(file: &mut std::fs::File, bytes: &mut [u8]) -> std::io::Result<bool> {
    use std::io::Read as _;
    match file.read_exact(bytes) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether a crash-orphaned segment file holds media a player can open: what that
/// takes is its container's to say. An error says nothing of what it holds.
fn probe_partial_segment(finished: &Path, path: &Path) -> std::io::Result<Probed> {
    #[cfg(test)]
    tests::a_read_may_fail()?;
    let is_ogg = finished
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("ogg"));
    if is_ogg {
        probe_partial_ogg(path)
    } else {
        probe_partial_movie(path)
    }
}

/// How many pages [`probe_partial_ogg`] reads before it gives up. The first
/// page with sound is the third; the cap only bounds a hostile file.
const MAX_SCANNED_PAGES: usize = 64;

/// Whether a crash-orphaned Ogg file holds sound: one COMPLETE page whose granule
/// position is past zero. The two header pages carry position 0 by the format's
/// rule, and a page that finishes no packet carries -1, so the first positive one is
/// the first sound any player can find. Every page before the tail the crash cut off
/// plays as it is.
fn probe_partial_ogg(path: &Path) -> std::io::Result<Probed> {
    use std::io::{Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    let mut offset: u64 = 0;
    for _ in 0..MAX_SCANNED_PAGES {
        // Capture pattern, version, flags, granule position (8 bytes, little
        // endian), serial, sequence, checksum, segment count.
        let mut header = [0u8; 27];
        file.seek(SeekFrom::Start(offset))?;
        if !fills(&mut file, &mut header)? {
            return Ok(Probed::Nothing);
        }
        if &header[..4] != b"OggS" {
            return Ok(Probed::Foreign);
        }
        let mut lacing = vec![0u8; usize::from(header[26])];
        if !fills(&mut file, &mut lacing)? {
            return Ok(Probed::Nothing);
        }
        let body: u64 = lacing.iter().map(|size| u64::from(*size)).sum();
        let end = offset + 27 + lacing.len() as u64 + body;
        if end > length {
            return Ok(Probed::Nothing);
        }
        let granule = i64::from_le_bytes([
            header[6], header[7], header[8], header[9], header[10], header[11], header[12],
            header[13],
        ]);
        if granule > 0 {
            return Ok(Probed::Plays);
        }
        offset = end;
    }
    Ok(Probed::Foreign)
}

/// Whether a crash-orphaned movie file holds media a player can open: a
/// COMPLETE top-level `moov` box (Story 41.3).
///
/// Standard ISO-BMFF framing — a 32-bit big-endian size then a 4CC type, with
/// `size == 1` meaning a 64-bit largesize follows and `size == 0` meaning the
/// box runs to the end of the file. A torn tail (fewer than 8 readable header
/// bytes, a size that overruns the file, or the unterminated `size == 0` form)
/// ends the walk, which is exactly the shape a killed writer leaves: the
/// growing `mdat` no `moof` indexes yet. Only boxes wholly contained in the
/// file count, so a `moov` the crash cut in half is not a `moov`.
///
/// The two shapes, as an abandoned `AVAssetWriter` actually leaves them (box
/// maps read off real output, macOS 26, `movieFragmentInterval` 4 s):
///
/// ```text
/// killed before the first flush: ftyp/20 wide/8 mdat/0      → no moov, nothing to play
/// killed after one flush:        ftyp/20 wide/8 mdat/5497 moov/1470 wide/8 mdat/4913 moof/636 mdat/0
/// ```
///
/// The `moov` arrives WITH the first flushed fragment, which is why its
/// presence is the whole test: before it there is not a frame any player can
/// find, and after it every flushed fragment plays with no remux. The
/// unterminated trailing `mdat/0` in both maps is the tail the crash dropped.
/// GStreamer's `mp4mux` lays its files down in the same order when it is asked to
/// write the first `moov` with the first fragment (`recorder_linux.rs`).
///
/// Reads only box headers and seeks over the payloads, so the cost is a
/// handful of `read`s on a multi-gigabyte file.
fn probe_partial_movie(path: &Path) -> std::io::Result<Probed> {
    use std::io::{Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    let mut offset: u64 = 0;
    for _ in 0..MAX_SCANNED_BOXES {
        let mut header = [0u8; 8];
        file.seek(SeekFrom::Start(offset))?;
        if !fills(&mut file, &mut header)? {
            return Ok(Probed::Nothing);
        }
        let mut size = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let kind = [header[4], header[5], header[6], header[7]];
        let mut header_len: u64 = 8;
        if size == 1 {
            let mut largesize = [0u8; 8];
            if !fills(&mut file, &mut largesize)? {
                return Ok(Probed::Nothing);
            }
            size = u64::from_be_bytes(largesize);
            header_len = 16;
        } else if size == 0 {
            // Unterminated: the box claims the rest of the file, which is the
            // one thing a crash cannot promise. Nothing after it to read. The
            // recorder leaves only its media so: a file of zeros is none of its.
            return Ok(if &kind == b"mdat" {
                Probed::Nothing
            } else {
                Probed::Foreign
            });
        }
        if size < header_len {
            return Ok(Probed::Foreign);
        }
        let Some(end) = offset.checked_add(size) else {
            return Ok(Probed::Foreign);
        };
        if end > length {
            // Truncated mid-box — the tail a crash drops, in a box of the recorder's.
            return Ok(if RECORDERS_BOXES.contains(&kind) {
                Probed::Nothing
            } else {
                Probed::Foreign
            });
        }
        if &kind == b"moov" {
            return Ok(Probed::Plays);
        }
        offset = end;
        if offset == length {
            return Ok(Probed::Nothing);
        }
    }
    Ok(Probed::Foreign)
}

/// The `(track, index)` a finished file name denotes when it is one a recorder writes, or
/// `None` for anything else: the one rule of what is a segment, for the ledger, for the
/// files still being written and for the finished ones beside them (Story 41.3).
///
/// Exactly the recorder's own form, with nothing between and nothing more:
/// `screen-####.mov`, `camera-####.mov`, `audio-####.m4a` (`.ogg` where Linux's recorder
/// found no AAC encoder). What is only near it, `screen-copy-0000.mov`, is somebody's
/// file: it is not touched, enters no ledger, and hides no segment.
fn session_segment_identity(file: &str) -> Option<(&'static str, u32)> {
    let kinds: [(&str, &str, &[&str]); 3] = [
        ("screen", SEGMENT_STEM_PREFIX, &["mov"]),
        ("camera", CAMERA_SEGMENT_STEM_PREFIX, &["mov"]),
        ("audio", AUDIO_SEGMENT_STEM_PREFIX, &["m4a", "ogg"]),
    ];
    let (stem, kind) = file.rsplit_once('.')?;
    kinds.into_iter().find_map(|(track, prefix, known)| {
        let digits = stem.strip_prefix(prefix)?;
        let index = digits.parse().ok()?;
        // Four digits, and more only where it takes more: so no index has two names.
        let is_own = known.contains(&kind) && digits == format!("{index:04}");
        is_own.then_some((track, index))
    })
}

/// Extract the segment index from a filename stem's **trailing numeric run**
/// (`"screen-0003"` → `3`), or `None` when the stem has no trailing digits (a
/// stray non-segment file) or the run overflows `u32`. Pure and total.
pub fn segment_index_from_stem(stem: &str) -> Option<u32> {
    let run_start = stem
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit())
        .last()
        .map(|(i, _)| i)?;
    stem[run_start..].parse().ok()
}

/// Sum the on-disk byte sizes of this session's own `screen-####.mov` — or, for an
/// audio-only session, `audio-####` — segment files in `folder` (Story 18.1): the
/// live figure behind the tray's elapsed/segment/size line.
///
/// Applies the exact ownership rule of [`SessionManifest::reconcile_from_dir`]
/// ([`session_segment_identity`]), so the growing tray figure always matches what
/// the eventual terminal manifest will report: a stray `*.mov` (a user drop), the
/// camera's own `camera-####.mov`, `manifest.json`, and directories never count. The segment being written right now counts
/// under its `.partial` name (Story 41.3): the suffix is what the tray figure
/// is *about* — a total that stalled until each rename landed would step
/// rather than climb. Best-effort and total — a missing/unreadable folder or
/// entry contributes 0, never an error, never a panic (the figure is a
/// convenience readout, not a ledger).
pub fn session_bytes_on_disk(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !matches!(
            session_segment_identity(split_partial_suffix(name).0),
            Some(("screen" | "audio", _))
        ) {
            continue;
        }
        // `fs::metadata` (follows symlinks) — the real file's current length; a
        // mid-write segment simply reports what has reached disk so far.
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        total = total.saturating_add(metadata.len());
    }
    total
}

/// The on-disk length of this session's **current** (open) segment — the
/// highest-index `screen-####.mov` (or `audio-####`) file in `folder` (Story 18.3) —
/// the numerator behind the in-app segment meter.
///
/// Applies the exact ownership rule of [`session_bytes_on_disk`], so a stray
/// `*.mov`, a `camera-####.mov`, `manifest.json`, and directories are ignored.
/// Whereas [`session_bytes_on_disk`] sums *all* segments (the total size line),
/// this returns only the length of the highest-index one — the segment capture
/// is actively writing — so the figure naturally falls back toward ~0 at each
/// gapless rotation as a fresh segment file starts. The open segment is the
/// `.partial` one (Story 41.3) — this readout is the one place that name is
/// the *point*, since the meter measures a file precisely while it is being
/// written. Best-effort and total: a missing/unreadable folder, no matching
/// segment, or an unreadable entry contributes 0, never an error, never a
/// panic.
pub fn current_segment_bytes_on_disk(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    let mut current: Option<(u32, u64)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(("screen" | "audio", index)) =
            session_segment_identity(split_partial_suffix(name).0)
        else {
            continue;
        };
        // `fs::metadata` (follows symlinks) — the real file's current length.
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        if current.is_none_or(|(highest, _)| index >= highest) {
            current = Some((index, metadata.len()));
        }
    }
    current.map_or(0, |(_, bytes)| bytes)
}

/// The screen-recording sidecar port (Story 16.2, AD-24, AD-27) — sits beside
/// [`keeper_core::platform::Platform`].
///
/// Native `async fn` dispatched **statically** via [`drive_session`] — no
/// `async-trait`, no trait object — exactly like `keeper_matrix::bridges::bbctl::BbctlRunner`.
/// The production impl (`keeper/src/recorder.rs`, `#[cfg(desktop)]`) spawns
/// `keeper-rec` via [`keeper_core::platform::Platform::sidecar_path`] and streams its parsed
/// NDJSON events; iOS and the not-available paths return [`CoreError::Unsupported`].
pub trait Recorder {
    /// Whether the `keeper-rec` sidecar can be resolved on this host / build.
    /// `false` (never an error) is the honest not-available signal.
    fn is_available(&self) -> bool;

    /// Run one recording session (Story 16.6): start capture per `params`,
    /// forwarding each recognized [`RecordingEvent`] to `on_event` **as it
    /// arrives**. When `stop` resolves, the port requests a graceful
    /// stop-and-finalize (the sidecar then emits its `stopping`/`finalized`
    /// events and ends the stream). Resolves `Ok(())` when the sidecar's event
    /// stream ends cleanly; a spawn/IO failure resolves
    /// [`CoreError::Recording`], and an unavailable sidecar resolves
    /// [`CoreError::Unsupported`]. Never panics on absent / garbage output.
    fn run_session(
        &self,
        params: SessionParams,
        stop: impl Future<Output = ()> + Send + 'static,
        on_event: Box<dyn FnMut(RecordingEvent) + Send>,
    ) -> impl Future<Output = Result<(), CoreError>> + Send;

    /// Run the `getCapabilities` handshake round-trip (Story 16.4, AD-34):
    /// version, feature flags, and per-TCC permission states, with the protocol
    /// version already verified against [`PROTOCOL_VERSION`]. An unavailable
    /// sidecar or a protocol-version mismatch resolves
    /// [`CoreError::Unsupported`]; a malformed response resolves
    /// [`RecordingError::Protocol`] via [`CoreError::Recording`]. Never a panic.
    fn get_capabilities(
        &self,
    ) -> impl Future<Output = Result<RecordingCapabilitiesVm, CoreError>> + Send;

    /// Run the `listSources` round-trip (Story 16.4, AD-34): the displays /
    /// applications / microphones / cameras the sidecar can offer as capture
    /// sources. Same error surface as [`Recorder::get_capabilities`].
    fn list_sources(&self) -> impl Future<Output = Result<RecordingSourcesVm, CoreError>> + Send;

    /// Run the `requestScreenRecording` round-trip (Story 16.5, AD-36): ask the
    /// sidecar to request Screen Recording access (the OS shows its one real
    /// prompt where allowed) and resolve the reported grant outcome — `true` when
    /// the grant is green after the request, `false` otherwise. Same error
    /// surface as [`Recorder::get_capabilities`].
    fn request_screen_recording(&self) -> impl Future<Output = Result<bool, CoreError>> + Send;

    /// Run the `requestMicrophone` round-trip (Story 19.3, FR-69, AD-36): ask
    /// the sidecar to request microphone access (the OS shows its one real
    /// prompt where allowed) and resolve the reported post-request
    /// [`TccPermission`] tri-state. Only ever called lazily — when the user
    /// enables the mic source, never preemptively. Same error surface as
    /// [`Recorder::get_capabilities`].
    fn request_microphone(&self) -> impl Future<Output = Result<TccPermission, CoreError>> + Send;

    /// Run the `requestCamera` round-trip (Story 20.1, FR-70, AD-36): ask
    /// the sidecar to request camera access (the OS shows its one real
    /// prompt where allowed) and resolve the reported post-request
    /// [`TccPermission`] tri-state. Only ever called lazily — when the user
    /// enables the Webcam switch, never preemptively; a denial never blocks
    /// Start (the mic precedent). Same error surface as
    /// [`Recorder::get_capabilities`].
    fn request_camera(&self) -> impl Future<Output = Result<TccPermission, CoreError>> + Send;
}

/// Drive one recording session to its terminal [`SessionState`] (Story 16.2).
/// Statically dispatched over `R: Recorder`.
///
/// Feeds each event the recorder reports into a [`RecordingSession`], reporting every
/// successful state change via `on_state`. Returns the terminal state on a clean
/// stream, or the **first** transition error (as [`CoreError::Recording`]) — a
/// sidecar/run failure surfaces as the recorder's own [`CoreError`]. Lock-simple and
/// panic-free.
///
/// `on_state` is flushed when the run **resolves**, not incrementally — the live,
/// per-event feed is [`Recorder::run_session`]'s `on_event` sink; `drive_session` is
/// the convenience that folds those events into a session and replays the observed
/// state changes (a live progress feed lands when a real consumer needs one, 16.3+).
/// Buffered transitions are replayed even when the run ultimately errors, so a
/// mid-stream sidecar/IO failure never silently discards the progress already seen.
pub async fn drive_session<R: Recorder>(
    recorder: &R,
    params: SessionParams,
    stop: impl Future<Output = ()> + Send + 'static,
    mut on_state: impl FnMut(SessionState) + Send,
) -> Result<SessionState, CoreError> {
    use std::sync::{Arc, Mutex};

    // The `on_event` sink must be `'static` (it is a `Box<dyn FnMut … + Send>`), so it
    // cannot borrow the non-`'static` `on_state`. The sink drives its own session and
    // records each successful state change into a shared buffer; the caller's
    // `on_state` is invoked from this outer scope after the run resolves. Since events
    // are only delivered while `run_session` is awaited, no state change is lost.
    let session = Arc::new(Mutex::new(RecordingSession::new()));
    let transitions: Arc<Mutex<Vec<SessionState>>> = Arc::new(Mutex::new(Vec::new()));
    let first_error: Arc<Mutex<Option<RecordingError>>> = Arc::new(Mutex::new(None));

    let sink = {
        let session = session.clone();
        let transitions = transitions.clone();
        let first_error = first_error.clone();
        Box::new(move |event: RecordingEvent| {
            // A poisoned lock would only happen on a prior panic while held; recover
            // the guard rather than panicking again (panic-free contract).
            let mut guard = session.lock().unwrap_or_else(|e| e.into_inner());
            match guard.apply(event) {
                Ok(()) => transitions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(guard.state()),
                Err(e) => {
                    let mut slot = first_error.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = Some(e);
                    }
                }
            }
        }) as Box<dyn FnMut(RecordingEvent) + Send>
    };

    let run_result = recorder.run_session(params, stop, sink).await;

    // Replay every buffered transition BEFORE propagating any error, so a mid-stream
    // sidecar/IO failure never silently discards the progress already observed.
    for state in transitions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
    {
        on_state(state);
    }

    // Precedence: a spawn/IO failure from the recorder, then the first illegal
    // transition, then the terminal state.
    run_result?;
    if let Some(e) = first_error.lock().unwrap_or_else(|e| e.into_inner()).take() {
        return Err(e.into());
    }
    let terminal = session.lock().unwrap_or_else(|e| e.into_inner()).state();
    Ok(terminal)
}

/// Post the Story 18.4 recording-**fault** native notification.
///
/// The click-through target is [`keeper_core::vm::NotifyTarget::None`] — coarse activation
/// summons/focuses the window, where the Recording view's banner carries the
/// Restart action. A notifier failure (or an unset port on a headless build) is
/// logged at `warn` and swallowed — it must never block the recording driver.
pub fn notify_recording_fault(platform: &dyn keeper_core::platform::Platform, reason: &str) {
    let title = "Recording failed".to_owned();
    let body = format!("{reason} — open keeper to restart the recording.");
    if let Err(e) = platform.notify(&title, &body, &keeper_core::vm::NotifyTarget::None) {
        // Best-effort: a notifier failure never blocks the recording driver.
        tracing::warn!(
            error = %e,
            "notify: could not post recording-fault notification; swallowing"
        );
    }
}

/// Post the Story 18.4 recording-**warning** native notification (closing Story
/// 19.4's deferred native-notification leg for non-fatal sticky warnings, e.g. a
/// microphone hot-unplug).
///
/// Called by the shell's recording driver on a warning **onset** only (the
/// snapshot's `warning` transitioning `None → Some`); a sticky warning that
/// merely repeats/updates never re-fires (the caller owns the dedup). The copy
/// says the recording continues — a warning is not a fault. Same suppression
/// policy as [`notify_recording_fault`]: bypasses DND and per-Network mute;
/// same [`keeper_core::vm::NotifyTarget::None`] coarse target; same swallowed-failure posture.
pub fn notify_recording_warning(platform: &dyn keeper_core::platform::Platform, message: &str) {
    let title = "Recording warning".to_owned();
    let body = format!("{message} — the recording is still running.");
    if let Err(e) = platform.notify(&title, &body, &keeper_core::vm::NotifyTarget::None) {
        // Best-effort: a notifier failure never blocks the recording driver.
        tracing::warn!(
            error = %e,
            "notify: could not post recording-warning notification; swallowing"
        );
    }
}

/// The warning codes that are an alarm: the recorder says them again and again, for as long
/// as the loss goes on.
pub fn alarm_of(code: &str) -> Option<keeper_core::vm::RecordingAlarmKind> {
    use keeper_core::vm::RecordingAlarmKind;
    match code {
        MIC_SILENT_CODE => Some(RecordingAlarmKind::MicSilent),
        NOTHING_HEARD_CODE => Some(RecordingAlarmKind::NothingHeard),
        _ => None,
    }
}

/// The microphone sends nothing but digital zeros.
pub const MIC_SILENT_CODE: &str = "micSilent";
/// It does, and the computer has played nothing since either.
pub const NOTHING_HEARD_CODE: &str = "nothingHeard";

/// The text under `key`, where there is any but blanks.
fn words(line: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    line.get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

/// Post the native notification for an alarm ([`alarm_of`]), each time it is said.
///
/// macOS may keep every notification back while the screen is recorded, so this is never
/// all a person is told: the recorder plays a sound, and the menu bar and the banner say it.
pub fn notify_recording_alarm(
    platform: &dyn keeper_core::platform::Platform,
    kind: keeper_core::vm::RecordingAlarmKind,
    message: &str,
) {
    use keeper_core::vm::RecordingAlarmKind;
    let title = match kind {
        RecordingAlarmKind::MicSilent => "Your voice is not being recorded",
        RecordingAlarmKind::NothingHeard => "No sound is being recorded",
    };
    if let Err(e) = platform.notify(title, message, &keeper_core::vm::NotifyTarget::None) {
        // Best-effort: a notifier failure never blocks the recording driver.
        tracing::warn!(
            error = %e,
            "notify: could not post recording-alarm notification; swallowing"
        );
    }
}

/// Post the native notification for a warning that left the session **paused**: its
/// microphone is gone and there is no other one (Linux's recorder).
///
/// Its own entry for [`notify_recording_stopped`]'s reason: the warning copy asserts
/// "the recording is still running". Same suppression policy and failure posture.
pub fn notify_recording_paused(platform: &dyn keeper_core::platform::Platform, reason: &str) {
    if let Err(e) = platform.notify(
        "Recording paused",
        reason,
        &keeper_core::vm::NotifyTarget::None,
    ) {
        // Best-effort: a notifier failure never blocks the recording driver.
        tracing::warn!(
            error = %e,
            "notify: could not post recording-paused notification; swallowing"
        );
    }
}

/// Post the Story 18.5 recording-**stopped** native notification for the live
/// disk guard's graceful hard-floor stop (`free < RECORDING_MIN_FREE_BYTES`).
///
/// A distinct entry from [`notify_recording_warning`] on purpose: the warning
/// copy asserts "the recording is still running", which would flatly contradict
/// a message announcing that the recording just stopped. This one carries the
/// stop reason verbatim (the core-owned copy, e.g. "Recording stopped — low
/// disk") with no such suffix. Same suppression policy as the fault/warning
/// legs: bypasses DND and per-Network mute, same [`keeper_core::vm::NotifyTarget::None`]
/// coarse target, same swallowed-failure posture.
pub fn notify_recording_stopped(platform: &dyn keeper_core::platform::Platform, reason: &str) {
    let title = "Recording stopped".to_owned();
    let body = reason.to_owned();
    if let Err(e) = platform.notify(&title, &body, &keeper_core::vm::NotifyTarget::None) {
        // Best-effort: a notifier failure never blocks the recording driver.
        tracing::warn!(
            error = %e,
            "notify: could not post recording-stopped notification; swallowing"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    /// A bare index-only [`RecordingEvent::SegmentClosed`] (no 17.1/17.4
    /// enrichment) — the shape most state-machine tests need.
    fn segment_closed(index: u32) -> RecordingEvent {
        RecordingEvent::SegmentClosed {
            index,
            path: None,
            bytes: None,
            track: None,
            pts_start: None,
            pts_end: None,
        }
    }

    // --- pure transition table ---------------------------------------------

    #[test]
    fn new_session_starts_idle() {
        let session = RecordingSession::new();
        assert_eq!(session.state(), SessionState::Idle);
        assert_eq!(session.segments_closed(), 0);
    }

    #[test]
    fn full_lifecycle_walks_every_state() {
        let mut session = RecordingSession::new();
        let steps = [
            (RecordingEvent::PreflightStarted, SessionState::Preflight),
            (RecordingEvent::CaptureStarted, SessionState::Recording),
            (RecordingEvent::SegmentRotating, SessionState::Rotating),
            (RecordingEvent::CaptureStarted, SessionState::Recording),
            (RecordingEvent::Stopping, SessionState::Stopping),
            (RecordingEvent::Finalized, SessionState::Finalized),
        ];
        for (event, expected) in steps {
            session.apply(event).expect("legal transition");
            assert_eq!(session.state(), expected);
        }
        assert_eq!(session.state(), SessionState::Finalized);
    }

    #[test]
    fn segment_closed_bumps_counter_without_changing_state() {
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(segment_closed(0))
            .expect("segmentClosed legal while Recording");
        assert_eq!(session.state(), SessionState::Recording);
        assert_eq!(session.segments_closed(), 1);
        // Legal while Rotating too.
        session
            .apply(RecordingEvent::SegmentRotating)
            .expect("legal transition");
        session
            .apply(segment_closed(1))
            .expect("segmentClosed legal while Rotating");
        assert_eq!(session.state(), SessionState::Rotating);
        assert_eq!(session.segments_closed(), 2);
    }

    // --- the pause and the clock (epic-journey-places, story 5) -------------

    fn closed(index: u32, bounds: Option<(f64, f64)>) -> RecordingEvent {
        RecordingEvent::SegmentClosed {
            index,
            path: None,
            bytes: None,
            track: Some("audio".to_owned()),
            pts_start: bounds.map(|(start, _)| start),
            pts_end: bounds.map(|(_, end)| end),
        }
    }

    /// Fold `events` into a machine and a clock the way the shell does; the clock is
    /// fed only what the machine took.
    fn played(events: Vec<(u64, RecordingEvent)>) -> (RecordingSession, RecordingClock) {
        let mut session = RecordingSession::new();
        let mut clock = RecordingClock::default();
        for (now, event) in events {
            session.apply(event.clone()).expect("a legal step");
            clock.apply(&event, now);
        }
        (session, clock)
    }

    #[test]
    fn a_paused_session_goes_on_or_ends_and_takes_nothing_else() {
        let paused = || {
            played(vec![
                (0, RecordingEvent::PreflightStarted),
                (0, RecordingEvent::CaptureStarted),
                (0, closed(0, None)),
                (0, RecordingEvent::Paused),
            ])
            .0
        };
        assert_eq!(paused().state(), SessionState::Paused);
        assert_eq!(
            ManifestStatus::from_state(SessionState::Paused),
            ManifestStatus::Recording,
            "a killed keeper leaves a paused session for the recovery pass"
        );
        let mut goes_on = paused();
        goes_on.apply(RecordingEvent::CaptureStarted).expect("on");
        assert_eq!(goes_on.state(), SessionState::Recording);
        assert_eq!(goes_on.segments_closed(), 1);
        let mut ends = paused();
        ends.apply(RecordingEvent::Stopping).expect("stop");
        ends.apply(RecordingEvent::Finalized).expect("finalized");
        let mut waits = paused();
        waits
            .apply(RecordingEvent::Warning {
                code: "micLost".to_owned(),
                message: "no microphone".to_owned(),
            })
            .expect("a paused session can still warn");
        assert_eq!(waits.state(), SessionState::Paused);
        assert_eq!(waits.warning(), Some("no microphone"));
        waits.apply(RecordingEvent::CaptureStarted).expect("on");
        assert_eq!(waits.warning(), None, "it does not wait any more");
        for refused in [
            closed(1, None),
            RecordingEvent::Paused,
            RecordingEvent::SegmentRotating,
        ] {
            assert!(paused().apply(refused.clone()).is_err(), "{refused:?}");
        }
        let mut idle = RecordingSession::new();
        assert!(idle.apply(RecordingEvent::Paused).is_err());
    }

    #[test]
    fn the_clock_counts_what_was_recorded_and_not_the_pauses() {
        // 2 s, a pause of an hour, 3 s in two segments, a stop from the pause.
        let hour = 3_600_000;
        let (_, clock) = played(vec![
            (500, RecordingEvent::PreflightStarted),
            (1_000, RecordingEvent::CaptureStarted),
            // Reported forty milliseconds after it ended: the length is the segment's.
            (3_040, closed(0, Some((0.0, 2.0)))),
            (3_041, RecordingEvent::Paused),
        ]);
        assert_eq!(
            (clock.recorded_ms(), clock.running_since_epoch_ms()),
            (2_000, None)
        );
        let (_, clock) = played(vec![
            (500, RecordingEvent::PreflightStarted),
            (1_000, RecordingEvent::CaptureStarted),
            (3_040, closed(0, Some((0.0, 2.0)))),
            (3_041, RecordingEvent::Paused),
            (hour, RecordingEvent::CaptureStarted),
            (hour + 1_030, RecordingEvent::SegmentRotating),
            (hour + 1_030, closed(1, Some((3_599.0, 3_600.0)))),
            (hour + 1_030, RecordingEvent::CaptureStarted),
        ]);
        assert_eq!(
            (clock.recorded_ms(), clock.running_since_epoch_ms()),
            (3_000, Some(hour + 1_030)),
            "the closed segment is all that was recorded until its close"
        );
        let mut clock = clock;
        clock.apply(&closed(2, Some((3_600.0, 3_602.0))), hour + 3_050);
        clock.apply(&RecordingEvent::Paused, hour + 3_050);
        clock.apply(&RecordingEvent::Stopping, 2 * hour);
        assert_eq!(
            (clock.recorded_ms(), clock.running_since_epoch_ms()),
            (5_000, None)
        );
    }

    /// The computer sleeps for an hour ten seconds into a segment of half an hour: the
    /// wall clock has it, and no file does.
    #[test]
    fn the_clock_does_not_count_a_sleep() {
        let (minute, hour) = (60_000, 3_600_000);
        let rotated = hour + 30 * minute;
        let (_, mut clock) = played(vec![
            (0, RecordingEvent::PreflightStarted),
            (0, RecordingEvent::CaptureStarted),
            (rotated, RecordingEvent::SegmentRotating),
            (rotated, closed(0, Some((0.0, 1_800.0)))),
            (rotated, RecordingEvent::CaptureStarted),
        ]);
        let shown = |clock: &RecordingClock, now: u64| {
            clock.recorded_ms() + now - clock.running_since_epoch_ms().expect("it runs")
        };
        assert_eq!(shown(&clock, rotated) / minute, 30);

        // The next one is noticed in the middle of a segment, by the wall clock alone.
        clock.skip(i64::try_from(hour).expect("fits"));
        assert_eq!(shown(&clock, rotated + hour + 2 * minute) / minute, 32);
        clock.apply(
            &closed(1, Some((1_800.0, 1_920.0))),
            rotated + hour + 2 * minute,
        );
        clock.apply(&RecordingEvent::Paused, rotated + hour + 2 * minute);
        clock.skip(i64::try_from(hour).expect("fits"));
        assert_eq!(
            (clock.recorded_ms(), clock.running_since_epoch_ms()),
            (32 * minute, None)
        );
    }

    #[test]
    fn a_macs_clock_counts_its_last_segment_and_a_camera_once() {
        // `keeper-rec` says nothing of the segment a stop closes, and closes the
        // camera's file beside the screen's.
        let camera = RecordingEvent::SegmentClosed {
            index: 0,
            path: None,
            bytes: None,
            track: Some("camera".to_owned()),
            pts_start: Some(0.0),
            pts_end: Some(10.0),
        };
        let (_, clock) = played(vec![
            (0, RecordingEvent::PreflightStarted),
            (0, RecordingEvent::CaptureStarted),
            (10_000, RecordingEvent::SegmentRotating),
            (10_000, segment_closed(0)),
            (10_000, camera),
            (10_000, RecordingEvent::CaptureStarted),
            (14_000, RecordingEvent::Stopping),
            (14_500, RecordingEvent::Finalized),
        ]);
        assert_eq!(
            (clock.recorded_ms(), clock.running_since_epoch_ms()),
            (14_000, None)
        );
    }

    #[test]
    fn failure_branch_reaches_failed_terminal() {
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Failed {
                message: "sidecar crashed".to_owned(),
            })
            .expect("Failed is legal from Recording");
        assert_eq!(session.state(), SessionState::Failed);
    }

    #[test]
    fn recovered_branch_reaches_recovered_terminal() {
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Stopping)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Recovered)
            .expect("Recovered is legal from Stopping");
        assert_eq!(session.state(), SessionState::Recovered);
    }

    #[test]
    fn illegal_segment_closed_while_idle_is_rejected() {
        let mut session = RecordingSession::new();
        let err = session
            .apply(segment_closed(0))
            .expect_err("segmentClosed while Idle is illegal");
        match err {
            RecordingError::IllegalTransition { from, event } => {
                assert_eq!(from, SessionState::Idle);
                assert_eq!(event, "segmentClosed");
            }
            other => panic!("expected IllegalTransition, got {other:?}"),
        }
        // State unchanged.
        assert_eq!(session.state(), SessionState::Idle);
    }

    #[test]
    fn illegal_capture_started_while_idle_is_rejected() {
        let mut session = RecordingSession::new();
        let err = session
            .apply(RecordingEvent::CaptureStarted)
            .expect_err("captureStarted while Idle is illegal");
        assert!(matches!(
            err,
            RecordingError::IllegalTransition {
                from: SessionState::Idle,
                ..
            }
        ));
        assert_eq!(session.state(), SessionState::Idle);
    }

    #[test]
    fn terminal_states_reject_further_events() {
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Stopping)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Finalized)
            .expect("legal transition");
        assert_eq!(session.state(), SessionState::Finalized);
        // No event, including Failed, escapes a terminal.
        assert!(session.apply(RecordingEvent::CaptureStarted).is_err());
        assert!(session
            .apply(RecordingEvent::Failed {
                message: "late".to_owned()
            })
            .is_err());
        assert_eq!(session.state(), SessionState::Finalized);
    }

    // --- non-fatal warning (Story 19.4) -------------------------------------

    /// A `micLost` warning event with the given message.
    fn warning(message: &str) -> RecordingEvent {
        RecordingEvent::Warning {
            code: "micLost".to_owned(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn warning_keeps_state_and_is_sticky_across_events() {
        // The never-abort proof (Story 19.4): a mic-loss warning mid-recording
        // changes NO state, segments keep closing, the sticky message is
        // last-write-wins, and the session still reaches `Finalized` on stop.
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(warning(
                "microphone disconnected — using system default input",
            ))
            .expect("warning is legal while Recording");
        assert_eq!(session.state(), SessionState::Recording, "no state change");
        assert_eq!(
            session.warning(),
            Some("microphone disconnected — using system default input")
        );
        // Segments keep closing; the warning survives every later event.
        session
            .apply(segment_closed(0))
            .expect("segmentClosed still legal after a warning");
        session
            .apply(RecordingEvent::SegmentRotating)
            .expect("legal transition");
        session
            .apply(warning("microphone disconnected — no microphone input"))
            .expect("warning is legal while Rotating");
        assert_eq!(
            session.warning(),
            Some("microphone disconnected — no microphone input"),
            "the sticky message is last-write-wins"
        );
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Stopping)
            .expect("legal transition");
        session
            .apply(warning("late but still live"))
            .expect("warning is legal while Stopping");
        session
            .apply(RecordingEvent::Finalized)
            .expect("legal transition");
        assert_eq!(
            session.state(),
            SessionState::Finalized,
            "a warned session still finalizes — never Failed"
        );
        assert_eq!(session.warning(), Some("late but still live"));
        assert_eq!(session.segments_closed(), 1);
    }

    /// The end of a warning is read as leniently as the warning, and takes its place.
    #[test]
    fn the_end_of_a_warning_takes_its_place() {
        let ended = |line: &str| match parse_event(line) {
            Some(RecordingEvent::WarningEnded { code, message }) => (code, message),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(
            ended(r#"{"event":"warningEnded","code":"micSilent","message":"m"}"#),
            ("micSilent".to_owned(), "m".to_owned())
        );
        for lean in [
            r#"{"event":"warningEnded"}"#,
            r#"{"event":"warningEnded","code":7,"message":" "}"#,
        ] {
            assert_eq!(
                ended(lean),
                ("unknown".to_owned(), "The sound is back".to_owned())
            );
        }
        let silent = |seconds: &str| {
            parse_event(&format!(r#"{{"event":"silentSoFar","seconds":{seconds}}}"#))
        };
        assert_eq!(
            silent("12.5"),
            Some(RecordingEvent::SilentSoFar { seconds: 12.5 })
        );
        for nonsense in ["-1", "null", "\"many\""] {
            assert_eq!(silent(nonsense), None);
        }

        // What changes of an alarm says nothing without both its words.
        assert_eq!(
            parse_event(
                r#"{"event":"warningChanged","code":"nothingHeard","message":"m","quiet":true}"#
            ),
            Some(RecordingEvent::WarningChanged {
                code: NOTHING_HEARD_CODE.to_owned(),
                message: "m".to_owned(),
                quiet: true,
            })
        );
        assert_eq!(
            parse_event(r#"{"event":"warningChanged","quiet":true}"#),
            None
        );

        let end = || RecordingEvent::WarningEnded {
            code: MIC_SILENT_CODE.to_owned(),
            message: "it sends sound again".to_owned(),
        };
        let mut session = RecordingSession::new();
        assert!(session.apply(end()).is_err(), "there is no session yet");
        // An alarm is no warning that stands: it takes away what said that the last one was
        // over, and leaves any other, as its end does.
        let alarm = || RecordingEvent::Warning {
            code: MIC_SILENT_CODE.to_owned(),
            message: "it sends no sound".to_owned(),
        };
        for event in [
            RecordingEvent::PreflightStarted,
            RecordingEvent::CaptureStarted,
            alarm(),
            end(),
        ] {
            session.apply(event).expect("legal");
        }
        assert_eq!(session.state(), SessionState::Recording);
        assert_eq!(session.warning(), Some("it sends sound again"));
        session.apply(alarm()).expect("legal");
        assert_eq!(session.warning(), None);
        for event in [warning("the disk is nearly full"), alarm(), end(), alarm()] {
            session.apply(event).expect("legal");
            assert_eq!(session.warning(), Some("the disk is nearly full"));
        }
    }

    #[test]
    fn warning_outside_live_states_is_rejected_without_effect() {
        // Idle and Preflight: not live yet — rejected, no warning recorded.
        for events in [vec![], vec![RecordingEvent::PreflightStarted]] {
            let mut session = RecordingSession::new();
            for event in events {
                session.apply(event).expect("legal setup transition");
            }
            let before = session.state();
            let err = session
                .apply(warning("too early"))
                .expect_err("warning outside live states is illegal");
            assert!(matches!(
                err,
                RecordingError::IllegalTransition { event, .. } if event == "warning"
            ));
            assert_eq!(session.state(), before, "state unchanged");
            assert_eq!(session.warning(), None, "no warning set");
        }
        // Terminal: a late warning never resurrects a settled session.
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Stopping)
            .expect("legal transition");
        session
            .apply(RecordingEvent::Finalized)
            .expect("legal transition");
        assert!(session.apply(warning("too late")).is_err());
        assert_eq!(session.state(), SessionState::Finalized);
        assert_eq!(session.warning(), None);
    }

    #[test]
    fn parse_warning_reads_code_and_message() {
        assert_eq!(
            parse_event(
                r#"{"event":"warning","code":"micLost","message":"microphone disconnected — using system default input"}"#
            ),
            Some(warning(
                "microphone disconnected — using system default input"
            ))
        );
    }

    #[test]
    fn parse_warning_tolerates_missing_or_malformed_fields() {
        // A missing / mistyped / blank `code` or `message` degrades to the
        // stable default, and unknown extra keys are ignored — the warning is
        // never dropped (unlike an unknown discriminator, which yields None).
        for line in [
            r#"{"event":"warning"}"#,
            r#"{"event":"warning","code":"micLost"}"#,
            r#"{"event":"warning","message":42}"#,
            r#"{"event":"warning","code":7,"message":"   "}"#,
            r#"{"event":"warning","code":"","message":null}"#,
        ] {
            match parse_event(line) {
                Some(RecordingEvent::Warning { code, message }) => {
                    assert!(!code.trim().is_empty(), "line {line:?}: defaulted code");
                    assert!(
                        !message.trim().is_empty(),
                        "line {line:?}: defaulted message"
                    );
                }
                other => panic!("line {line:?} must parse as a Warning, got {other:?}"),
            }
        }
        // A fully-specified line with an unknown extra key keeps its fields.
        assert_eq!(
            parse_event(r#"{"event":"warning","code":"micLost","message":"m","extra":true}"#),
            Some(warning("m"))
        );
    }

    #[test]
    fn a_log_line_is_never_an_event_and_an_event_is_never_a_log_line() {
        // The sidecar's diagnostic channel must not move the session machine,
        // and a warning must not be swallowed as a mere log line.
        let log = r#"{"event":"log","level":"warn","message":"microphone went quiet"}"#;
        assert_eq!(parse_event(log), None);
        assert_eq!(
            parse_log(log),
            Some(SidecarLog {
                level: SidecarLogLevel::Warn,
                message: "microphone went quiet".to_owned(),
            })
        );
        let warning_line = r#"{"event":"warning","code":"micLost","message":"m"}"#;
        assert_eq!(parse_log(warning_line), None);
        assert!(parse_event(warning_line).is_some());
    }

    #[test]
    fn a_log_line_keeps_its_level_and_a_garbled_level_is_written_always() {
        let level = |line: &str| parse_log(line).map(|log| log.level);
        assert_eq!(
            level(r#"{"event":"log","level":"info","message":"m"}"#),
            Some(SidecarLogLevel::Info)
        );
        for line in [
            r#"{"event":"log","level":"loud","message":"m"}"#,
            r#"{"event":"log","level":3,"message":"m"}"#,
            r#"{"event":"log","message":"m"}"#,
        ] {
            assert_eq!(level(line), Some(SidecarLogLevel::Warn), "line {line:?}");
        }
    }

    #[test]
    fn a_log_line_stays_one_bounded_line_and_an_empty_one_is_nothing() {
        let forged = parse_log(
            r#"{"event":"log","level":"warn","message":"mic\n2026-10-16 ERROR forged\r"}"#,
        )
        .expect("a message with control characters is still logged");
        assert!(!forged.message.contains(['\n', '\r']));
        let long = format!(
            r#"{{"event":"log","level":"warn","message":"{}"}}"#,
            "é".repeat(SIDECAR_LOG_MAX_CHARS + 1)
        );
        assert_eq!(
            parse_log(&long).expect("long").message.chars().count(),
            SIDECAR_LOG_MAX_CHARS
        );
        for line in [
            r#"{"event":"log","level":"warn","message":"  "}"#,
            r#"{"event":"log","level":"warn"}"#,
            r#"{"event":"log","level":"warn","message":7}"#,
            "not json",
        ] {
            assert_eq!(parse_log(line), None, "line {line:?}");
        }
    }

    #[tokio::test]
    async fn drive_session_with_a_warning_still_finalizes() {
        // The simulated-signal never-abort proof at the drive level (Story
        // 19.4): a warning mid-stream is folded in without an error and the
        // run still resolves the Finalized terminal.
        let recorder = FakeRecorder::new(
            true,
            vec![
                RecordingEvent::PreflightStarted,
                RecordingEvent::CaptureStarted,
                warning("microphone disconnected — using system default input"),
                segment_closed(0),
                RecordingEvent::Stopping,
                RecordingEvent::Finalized,
            ],
        );
        let (on_state, _seen) = state_collector();
        let terminal = drive_session(&recorder, test_params(), std::future::pending(), on_state)
            .await
            .expect("a warning is never a drive error");
        assert_eq!(terminal, SessionState::Finalized);
    }

    // --- parse_event fixtures ----------------------------------------------

    #[test]
    fn parse_state_lines_map_to_events() {
        assert_eq!(
            parse_event(r#"{"event":"state","state":"preflight"}"#),
            Some(RecordingEvent::PreflightStarted)
        );
        assert_eq!(
            parse_event(r#"{"event":"state","state":"recording"}"#),
            Some(RecordingEvent::CaptureStarted)
        );
        assert_eq!(
            parse_event(r#"{"event":"state","state":"rotating"}"#),
            Some(RecordingEvent::SegmentRotating)
        );
        assert_eq!(
            parse_event(r#"{"event":"state","state":"stopping"}"#),
            Some(RecordingEvent::Stopping)
        );
        assert_eq!(
            parse_event(r#"{"event":"state","state":"finalized"}"#),
            Some(RecordingEvent::Finalized)
        );
        assert_eq!(
            parse_event(r#"{"event":"state","state":"recovered"}"#),
            Some(RecordingEvent::Recovered)
        );
    }

    #[test]
    fn parse_segment_closed_reads_index() {
        assert_eq!(
            parse_event(r#"{"event":"segmentClosed","index":3}"#),
            Some(segment_closed(3))
        );
    }

    #[test]
    fn parse_enriched_segment_closed_yields_the_ledger_fields() {
        // Story 17.1/17.2/17.4 cross-language seam guard: the sidecar's
        // enriched `segmentClosed` (`path`/`bytes`/`track` + the 17.4
        // host-clock `ptsStart`/`ptsEnd` bounds) parses into the enriched
        // event carrying the segment-ledger data, and the state machine still
        // bumps its counter without a state change.
        let line = r#"{"event":"segmentClosed","index":2,"path":"/rec/keeper/screen-0002.mov","bytes":123,"track":"screen","ptsStart":1000.5,"ptsEnd":1030.25}"#;
        assert_eq!(
            parse_event(line),
            Some(RecordingEvent::SegmentClosed {
                index: 2,
                path: Some("/rec/keeper/screen-0002.mov".to_owned()),
                bytes: Some(123),
                track: Some("screen".to_owned()),
                pts_start: Some(1000.5),
                pts_end: Some(1030.25),
            })
        );
        let mut session = RecordingSession::new();
        session
            .apply(RecordingEvent::PreflightStarted)
            .expect("legal transition");
        session
            .apply(RecordingEvent::CaptureStarted)
            .expect("legal transition");
        let event = parse_event(line).expect("enriched line parses");
        session
            .apply(event)
            .expect("segmentClosed legal while Recording");
        assert_eq!(session.state(), SessionState::Recording);
        assert_eq!(session.segments_closed(), 1);
    }

    #[test]
    fn parse_bare_segment_closed_is_tolerated_with_none_extras() {
        // Absent OR mistyped enrichment fields must not drop the event — the
        // index is the only required field; extras (including the 17.4 PTS
        // bounds) degrade to `None`.
        assert_eq!(
            parse_event(r#"{"event":"segmentClosed","index":5}"#),
            Some(segment_closed(5))
        );
        assert_eq!(
            parse_event(
                r#"{"event":"segmentClosed","index":5,"path":7,"bytes":"big","track":[],"ptsStart":"soon","ptsEnd":null}"#
            ),
            Some(segment_closed(5))
        );
    }

    #[test]
    fn parse_segment_closed_bounds_are_read_independently() {
        // One present + one absent/mistyped bound must not couple: each bound
        // degrades to `None` on its own (a partial report keeps what it can).
        assert_eq!(
            parse_event(r#"{"event":"segmentClosed","index":1,"ptsStart":2.5}"#),
            Some(RecordingEvent::SegmentClosed {
                index: 1,
                path: None,
                bytes: None,
                track: None,
                pts_start: Some(2.5),
                pts_end: None,
            })
        );
        assert_eq!(
            parse_event(r#"{"event":"segmentClosed","index":1,"ptsStart":"x","ptsEnd":9.75}"#),
            Some(RecordingEvent::SegmentClosed {
                index: 1,
                path: None,
                bytes: None,
                track: None,
                pts_start: None,
                pts_end: Some(9.75),
            })
        );
    }

    #[test]
    fn parse_error_reads_message() {
        assert_eq!(
            parse_event(r#"{"event":"error","message":"boom"}"#),
            Some(RecordingEvent::Failed {
                message: "boom".to_owned()
            })
        );
    }

    #[test]
    fn parse_error_without_message_still_fails_never_swallows() {
        // A failure report with a missing/mistyped/blank `message` must NOT be dropped —
        // it surfaces a `Failed` with a NON-BLANK fallback so the session still reaches
        // its terminal AND the Story 18.4 loud-failure triad (tray/notification/banner)
        // always names a reason, never a reasonless "Recording failed — ".
        for line in [
            r#"{"event":"error"}"#,
            r#"{"event":"error","message":42}"#,
            r#"{"event":"error","message":{"nested":true}}"#,
            r#"{"event":"error","message":""}"#,
            r#"{"event":"error","message":"   "}"#,
        ] {
            let Some(RecordingEvent::Failed { message }) = parse_event(line) else {
                panic!("error line {line:?} must surface a Failed, never None");
            };
            assert!(
                !message.trim().is_empty(),
                "error line {line:?} must carry a non-blank reason for the triad"
            );
        }
    }

    #[test]
    fn parse_unknown_and_malformed_lines_return_none() {
        // Unknown discriminator.
        assert_eq!(parse_event(r#"{"event":"heartbeat"}"#), None);
        // Unknown state value.
        assert_eq!(parse_event(r#"{"event":"state","state":"warp"}"#), None);
        // Missing required field.
        assert_eq!(parse_event(r#"{"event":"segmentClosed"}"#), None);
        assert_eq!(parse_event(r#"{"event":"state"}"#), None);
        // Wrong field type.
        assert_eq!(
            parse_event(r#"{"event":"segmentClosed","index":"x"}"#),
            None
        );
        // Not JSON / not an object / empty.
        assert_eq!(parse_event("not json at all"), None);
        assert_eq!(parse_event("[1,2,3]"), None);
        assert_eq!(parse_event(""), None);
    }

    /// A recorded multi-line NDJSON fixture stream (Story 16.4 AC): `state` /
    /// `segmentClosed` / `error` lines interleaved with a blank and a garbage line.
    /// Replaying it line-by-line through [`parse_event`] must yield exactly the
    /// recognized event sequence, skipping blank/garbage — no hardware, no panic.
    const EVENT_FIXTURE_STREAM: &str = concat!(
        r#"{"event":"state","state":"preflight"}"#,
        "\n",
        r#"{"event":"state","state":"recording"}"#,
        "\n",
        "\n", // blank line — skipped
        r#"{"event":"segmentClosed","index":0}"#,
        "\n",
        "this line is garbage, not JSON\n",
        r#"{"event":"state","state":"rotating"}"#,
        "\n",
        r#"{"event":"state","state":"recording"}"#,
        "\n",
        r#"{"event":"error","message":"disk full"}"#,
        "\n",
    );

    #[test]
    fn event_fixture_stream_replays_to_exact_sequence() {
        let events: Vec<RecordingEvent> = EVENT_FIXTURE_STREAM
            .lines()
            .filter_map(parse_event)
            .collect();
        assert_eq!(
            events,
            vec![
                RecordingEvent::PreflightStarted,
                RecordingEvent::CaptureStarted,
                segment_closed(0),
                RecordingEvent::SegmentRotating,
                RecordingEvent::CaptureStarted,
                RecordingEvent::Failed {
                    message: "disk full".to_owned()
                },
            ],
            "blank/garbage lines must be skipped, recognized lines mapped in order"
        );
    }

    // --- NDJSON-RPC wire half (Story 16.4) ----------------------------------

    /// A healthy `getCapabilities` response line matching [`PROTOCOL_VERSION`].
    const CAPABILITIES_RESPONSE: &str = r#"{"id":1,"result":{"protocolVersion":1,"macos":"15.5.0","features":{"systemAudio":true,"microphone":false,"camera":false},"permissions":{"screenRecording":"granted","microphone":"notDetermined","camera":"notDetermined"}}}"#;

    /// A healthy `listSources` response line: a real display plus a real
    /// application (Story 19.1) — one with an icon data-URI, one without (icon
    /// `null`) — exercising the `RecordingApplicationVm.icon: Option` mapping.
    const SOURCES_RESPONSE: &str = r#"{"id":2,"result":{"displays":[{"id":1,"width":3456,"height":2234,"isMain":true}],"applications":[{"bundleId":"com.apple.Safari","name":"Safari","pid":501,"icon":"data:image/png;base64,iVBORw0KGgo="},{"bundleId":"com.example.NoIcon","name":"No Icon","pid":777,"icon":null}],"microphones":[],"cameras":[]}}"#;

    #[test]
    fn request_builders_emit_the_wire_shape() {
        assert_eq!(
            capabilities_request(1),
            r#"{"id":1,"method":"getCapabilities"}"#
        );
        assert_eq!(
            list_sources_request(2),
            r#"{"id":2,"method":"listSources"}"#
        );
        assert_eq!(
            request_screen_recording_request(3),
            r#"{"id":3,"method":"requestScreenRecording"}"#
        );
        assert_eq!(
            request_microphone_request(6),
            r#"{"id":6,"method":"requestMicrophone"}"#
        );
        assert_eq!(
            request_camera_request(7),
            r#"{"id":7,"method":"requestCamera"}"#
        );
        // No line framing inside the request — the shell port owns the newline.
        assert!(!capabilities_request(7).contains('\n'));
        assert!(!request_screen_recording_request(7).contains('\n'));
        assert!(!request_microphone_request(7).contains('\n'));
        assert!(!request_camera_request(7).contains('\n'));
    }

    #[test]
    fn start_recording_request_carries_the_segmentation_params() {
        // Story 17.5 (FR-72): every `start` always carries the configured
        // segment size and duration cap (in seconds) alongside the 16.6 fields.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: Some(7),
            application: None,
            system_audio: true,
            microphone: None,
            camera: None,
            segment_mb: 800,
            max_segment_seconds: 2700,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(4, &params);
        assert!(!line.contains('\n'), "the shell port owns line framing");
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["id"], 4);
        assert_eq!(wire["method"], "startRecording");
        assert_eq!(wire["params"]["path"], "/tmp/keeper-rec/screen-0000.mov");
        assert_eq!(wire["params"]["systemAudio"], true);
        assert_eq!(wire["params"]["displayId"], 7);
        assert_eq!(wire["params"]["segmentMB"], 800);
        assert_eq!(wire["params"]["maxSegmentSeconds"], 2700);
        assert_eq!(wire["params"]["fps"], 30);

        // Without a display id the segmentation fields still always appear.
        let main_display = SessionParams {
            display_id: None,
            ..params
        };
        let wire: serde_json::Value =
            serde_json::from_str(&start_recording_request(5, &main_display))
                .expect("request is JSON");
        assert!(wire["params"].get("displayId").is_none());
        assert_eq!(wire["params"]["segmentMB"], 800);
        assert_eq!(wire["params"]["maxSegmentSeconds"], 2700);
    }

    #[test]
    fn start_recording_request_carries_system_audio_off() {
        // Story 19.2: toggling the Audio card off threads `system_audio: false`
        // all the way to the wire's `"systemAudio"` field — the sidecar reads
        // this to skip `capturesAudio`/`excludesCurrentProcessAudio` and write
        // no audio track (16.6). The default-`true` case is covered by
        // `start_recording_request_carries_the_segmentation_params` above.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: false,
            microphone: None,
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(6, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["systemAudio"], false);
    }

    #[test]
    fn start_recording_request_omits_mic_fields_while_off() {
        // Story 19.3: a mic-off session (`microphone: None`) carries NO
        // `micEnabled`/`micDeviceId` key at all — the 16.6/19.2 wire stays
        // byte-for-byte unchanged, and the sidecar adds no mic track.
        let params = SessionParams {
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
        };
        let line = start_recording_request(10, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert!(
            wire["params"].get("micEnabled").is_none(),
            "a mic-off session must not carry micEnabled"
        );
        assert!(
            wire["params"].get("micDeviceId").is_none(),
            "a mic-off session must not carry micDeviceId"
        );
        // Story 22.7: the echo-cancellation key lives INSIDE the mic block, so
        // a mic-off wire must not carry it either — the sidecar's absent-default
        // is `true`, and a mic-off session has nothing to cancel.
        assert!(
            wire["params"].get("echoCancellation").is_none(),
            "a mic-off session must not carry echoCancellation"
        );
    }

    #[test]
    fn start_recording_request_carries_echo_cancellation_on() {
        // Story 22.7: the mic on with echo cancellation on (the default) —
        // `echoCancellation: true` rides beside `micEnabled`.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: true,
            microphone: Some(MicSelection {
                device_id: None,
                echo_cancellation: true,
            }),
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(17, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["micEnabled"], true);
        assert_eq!(wire["params"]["echoCancellation"], true);
    }

    #[test]
    fn start_recording_request_carries_echo_cancellation_off() {
        // Story 22.7: turning the switch off threads `false` all the way to the
        // wire — the sidecar then runs today's mic path verbatim, warning-free.
        // Explicit `false` matters: an ABSENT key means ON sidecar-side, so the
        // off state must never be expressed by omission.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: true,
            microphone: Some(MicSelection {
                device_id: Some("MIC".to_owned()),
                echo_cancellation: false,
            }),
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(18, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["micEnabled"], true);
        assert_eq!(wire["params"]["micDeviceId"], "MIC");
        assert_eq!(
            wire["params"]["echoCancellation"], false,
            "off must be carried explicitly, never by omission"
        );
    }

    #[test]
    fn start_recording_request_carries_mic_enabled_with_default_input() {
        // Story 19.3: the mic on with the system default input — `micEnabled:
        // true` and NO `micDeviceId` (its absence means the default device).
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: true,
            microphone: Some(MicSelection {
                device_id: None,
                echo_cancellation: true,
            }),
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(11, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["micEnabled"], true);
        assert!(
            wire["params"].get("micDeviceId").is_none(),
            "the system default input must omit micDeviceId"
        );
        // The 16.6/19.2 fields ride along unchanged.
        assert_eq!(wire["params"]["systemAudio"], true);
        assert_eq!(wire["params"]["segmentMB"], 500);
    }

    #[test]
    fn start_recording_request_carries_mic_device_id() {
        // Story 19.3: a specific device picked in the Audio card threads its
        // opaque unique id through as `micDeviceId`.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: false,
            microphone: Some(MicSelection {
                device_id: Some("X".to_owned()),
                echo_cancellation: true,
            }),
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(12, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["micEnabled"], true);
        assert_eq!(wire["params"]["micDeviceId"], "X");
        // The mic is independent of system audio — off here, mic still on.
        assert_eq!(wire["params"]["systemAudio"], false);
    }

    #[test]
    fn parse_request_microphone_result_maps_every_status() {
        // Story 19.3: the sidecar's post-request audio-permission tri-state
        // maps onto `TccPermission` verbatim.
        for (status, expected) in [
            ("granted", TccPermission::Granted),
            ("denied", TccPermission::Denied),
            ("notDetermined", TccPermission::NotDetermined),
        ] {
            let line = format!(r#"{{"id":6,"result":{{"status":"{status}"}}}}"#);
            assert_eq!(
                parse_request_microphone_result(&line).expect("status parses"),
                expected
            );
        }
    }

    #[test]
    fn parse_request_microphone_result_surfaces_faults() {
        // A sidecar `error` answer, a missing status, and an unknown status
        // string all surface as `Protocol` — never a panic.
        for line in [
            r#"{"id":6,"error":{"code":"unknownMethod","message":"unknown method"}}"#,
            r#"{"id":6,"result":{}}"#,
            r#"{"id":6,"result":{"status":"maybe"}}"#,
            "not json",
        ] {
            assert!(
                matches!(
                    parse_request_microphone_result(line),
                    Err(RecordingError::Protocol(_))
                ),
                "line {line:?} must surface a Protocol fault"
            );
        }
    }

    #[test]
    fn start_recording_request_omits_camera_fields_while_off() {
        // Story 20.1: a camera-off session (`camera: None`, the default)
        // carries NO `cameraEnabled`/`cameraDeviceId` key at all — the
        // pre-20.1 wire stays byte-for-byte unchanged, and the sidecar
        // writes no camera file and touches no Camera-TCC.
        let params = SessionParams {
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
        };
        let line = start_recording_request(14, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert!(
            wire["params"].get("cameraEnabled").is_none(),
            "a camera-off session must not carry cameraEnabled"
        );
        assert!(
            wire["params"].get("cameraDeviceId").is_none(),
            "a camera-off session must not carry cameraDeviceId"
        );
    }

    #[test]
    fn start_recording_request_carries_camera_enabled_with_default_device() {
        // Story 20.1: the webcam on with the system default camera —
        // `cameraEnabled: true` and NO `cameraDeviceId` (its absence means
        // the default device, the mic-wire precedent).
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: true,
            microphone: None,
            camera: Some(CameraSelection { device_id: None }),
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(15, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["cameraEnabled"], true);
        assert!(
            wire["params"].get("cameraDeviceId").is_none(),
            "the system default camera must omit cameraDeviceId"
        );
        // The earlier fields ride along unchanged.
        assert_eq!(wire["params"]["systemAudio"], true);
        assert_eq!(wire["params"]["segmentMB"], 500);
    }

    #[test]
    fn start_recording_request_carries_camera_device_id_and_mic_together() {
        // Story 20.1: a specific camera picked on the Webcam card threads its
        // opaque unique id through as `cameraDeviceId` — and the camera is
        // independent of the mic (both sources on, distinct keys).
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            display_id: None,
            application: None,
            system_audio: false,
            microphone: Some(MicSelection {
                device_id: Some("MIC".to_owned()),
                echo_cancellation: true,
            }),
            camera: Some(CameraSelection {
                device_id: Some("CAM".to_owned()),
            }),
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(16, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["cameraEnabled"], true);
        assert_eq!(wire["params"]["cameraDeviceId"], "CAM");
        assert_eq!(wire["params"]["micEnabled"], true);
        assert_eq!(wire["params"]["micDeviceId"], "MIC");
        assert_eq!(wire["params"]["systemAudio"], false);
    }

    #[test]
    fn parse_request_camera_result_maps_every_status() {
        // Story 20.1: the sidecar's post-request video-permission tri-state
        // maps onto `TccPermission` verbatim (the requestMicrophone twin).
        for (status, expected) in [
            ("granted", TccPermission::Granted),
            ("denied", TccPermission::Denied),
            ("notDetermined", TccPermission::NotDetermined),
        ] {
            let line = format!(r#"{{"id":7,"result":{{"status":"{status}"}}}}"#);
            assert_eq!(
                parse_request_camera_result(&line).expect("status parses"),
                expected
            );
        }
    }

    #[test]
    fn parse_request_camera_result_surfaces_faults() {
        // A sidecar `error` answer, a missing status, and an unknown status
        // string all surface as `Protocol` — never a panic.
        for line in [
            r#"{"id":7,"error":{"code":"unknownMethod","message":"unknown method"}}"#,
            r#"{"id":7,"result":{}}"#,
            r#"{"id":7,"result":{"status":"maybe"}}"#,
            "not json",
        ] {
            assert!(
                matches!(
                    parse_request_camera_result(line),
                    Err(RecordingError::Protocol(_))
                ),
                "line {line:?} must surface a Protocol fault"
            );
        }
    }

    #[test]
    fn start_recording_request_app_target_wins_over_display() {
        // Story 19.1: an application target emits `applicationPid`+`bundleId`
        // and OMITS `displayId` (even when a display id is also set), so the
        // sidecar builds the exclusionary app-scoped filter.
        let params = SessionParams {
            output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
            // A stray display id must be ignored once an app target is present.
            display_id: Some(7),
            application: Some(ApplicationTarget {
                pid: 4242,
                bundle_id: "com.apple.Safari".to_owned(),
            }),
            system_audio: true,
            microphone: None,
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 1800,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: false,
        };
        let line = start_recording_request(9, &params);
        let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
        assert_eq!(wire["params"]["applicationPid"], 4242);
        assert_eq!(wire["params"]["bundleId"], "com.apple.Safari");
        assert!(
            wire["params"].get("displayId").is_none(),
            "an application target must omit displayId"
        );
        // The always-present segmentation + audio fields are unchanged.
        assert_eq!(wire["params"]["systemAudio"], true);
        assert_eq!(wire["params"]["segmentMB"], 500);
        assert_eq!(wire["params"]["maxSegmentSeconds"], 1800);
    }

    #[test]
    fn start_recording_request_always_carries_fps() {
        // Story 19.5: every `start` carries an always-present `"fps"` field
        // (like `segmentMB`) — 30 by default and 60 when selected. The sidecar
        // decodes it best-effort (absent → 30), so the field stays additive and
        // PROTOCOL_VERSION stays 1.
        for fps in [30u32, 60] {
            let params = SessionParams {
                output_path: "/tmp/keeper-rec/screen-0000.mov".to_owned(),
                display_id: None,
                application: None,
                system_audio: true,
                microphone: None,
                camera: None,
                segment_mb: 500,
                max_segment_seconds: 1800,
                fps,
                codec: "h264".to_owned(),
                scale_percent: 100,
                audio_only: false,
            };
            let line = start_recording_request(13, &params);
            let wire: serde_json::Value = serde_json::from_str(&line).expect("request is JSON");
            assert_eq!(wire["params"]["fps"], fps, "fps {fps} must ride the wire");
        }
    }

    #[test]
    fn evaluate_destination_accepts_a_usable_folder() {
        // Story 19.5: exists/creatable + writable + roomy volume → Ok.
        assert!(
            evaluate_destination(true, true, 500 * 1_000_000_000, RECORDING_MIN_FREE_BYTES).is_ok()
        );
    }

    #[test]
    fn evaluate_destination_rejects_a_non_directory() {
        // A destination that neither exists nor can be created is the most
        // fundamental rejection — it wins over writability and free space.
        assert_eq!(
            evaluate_destination(false, false, 0, RECORDING_MIN_FREE_BYTES),
            Err(DestinationRejection::NotADirectory)
        );
    }

    #[test]
    fn evaluate_destination_rejects_an_unwritable_folder() {
        assert_eq!(
            evaluate_destination(true, false, 500 * 1_000_000_000, RECORDING_MIN_FREE_BYTES),
            Err(DestinationRejection::NotWritable)
        );
    }

    #[test]
    fn evaluate_destination_rejects_simulated_low_free_space() {
        // The simulated-signal proof: the low-free-space path is exercised by
        // injecting a small `free_bytes` — never by filling a real disk. The
        // rejection carries both figures so the error can name the shortfall.
        let free = RECORDING_MIN_FREE_BYTES - 1;
        assert_eq!(
            evaluate_destination(true, true, free, RECORDING_MIN_FREE_BYTES),
            Err(DestinationRejection::InsufficientSpace {
                free_bytes: free,
                required_bytes: RECORDING_MIN_FREE_BYTES,
            })
        );
        // The rejection's message is actionable and secret-free — it names the
        // figures and the fix, never a filesystem path.
        let message = DestinationRejection::InsufficientSpace {
            free_bytes: free,
            required_bytes: RECORDING_MIN_FREE_BYTES,
        }
        .to_string();
        assert!(message.contains("free up space"), "actionable: {message}");
        assert!(!message.contains('/'), "secret-free (no path): {message}");
    }

    #[test]
    fn evaluate_destination_accepts_the_exact_floor() {
        // Exactly the hard floor is enough — the guard is `<`, not `<=`.
        assert!(evaluate_destination(
            true,
            true,
            RECORDING_MIN_FREE_BYTES,
            RECORDING_MIN_FREE_BYTES
        )
        .is_ok());
    }

    // --- Story 18.5: live disk-guard policy (simulated free-space signal) ---

    /// Shorthand: plan one guard tick at the authored thresholds.
    fn plan(free_bytes: u64, latch: &mut DiskGuardLatch) -> DiskGuardAction {
        plan_disk_guard_action(
            free_bytes,
            RECORDING_WARN_FREE_BYTES,
            RECORDING_MIN_FREE_BYTES,
            latch,
        )
    }

    #[test]
    fn evaluate_disk_guard_classifies_the_bands_and_exact_boundaries() {
        // The whole guard is exercised by injecting simulated `free_bytes` —
        // never by filling a real disk.
        let warn = RECORDING_WARN_FREE_BYTES;
        let floor = RECORDING_MIN_FREE_BYTES;
        // Healthy band: at or above the warn threshold.
        assert_eq!(
            evaluate_disk_guard(u64::MAX, warn, floor),
            DiskGuardDecision::Ok
        );
        assert_eq!(
            evaluate_disk_guard(warn + 1, warn, floor),
            DiskGuardDecision::Ok
        );
        // Exactly the warn threshold is still Ok — the guard is `<`, not `<=`
        // (mirrors `evaluate_destination`'s floor boundary).
        assert_eq!(
            evaluate_disk_guard(warn, warn, floor),
            DiskGuardDecision::Ok
        );
        // Warn band: below warn, at or above the floor.
        assert_eq!(
            evaluate_disk_guard(warn - 1, warn, floor),
            DiskGuardDecision::Warn
        );
        // Exactly the floor still warns rather than stops.
        assert_eq!(
            evaluate_disk_guard(floor, warn, floor),
            DiskGuardDecision::Warn
        );
        // Stop band: below the floor.
        assert_eq!(
            evaluate_disk_guard(floor - 1, warn, floor),
            DiskGuardDecision::Stop
        );
        assert_eq!(evaluate_disk_guard(0, warn, floor), DiskGuardDecision::Stop);
    }

    #[test]
    fn plan_disk_guard_warn_fires_once_with_the_free_space_copy() {
        let mut latch = DiskGuardLatch::default();
        // 9 GiB free: inside the warn band. The copy names the probed figure
        // in decimal GB (the pre-start rejection's formatting).
        let free = 9 * 1024 * 1024 * 1024;
        assert_eq!(
            plan(free, &mut latch),
            DiskGuardAction::Warn {
                message: "Low disk space — 9.7 GB free".to_owned(),
            }
        );
        assert!(latch.warned);
        assert!(!latch.stopped);
        // Warn-sticky: later ticks still in the warn band plan nothing more —
        // the sticky warning persists on the snapshot; no repeat notification.
        assert_eq!(plan(free, &mut latch), DiskGuardAction::None);
        assert_eq!(plan(free - 1024, &mut latch), DiskGuardAction::None);
    }

    #[test]
    fn plan_disk_guard_warn_then_stop_yields_each_event_exactly_once() {
        let mut latch = DiskGuardLatch::default();
        assert!(matches!(
            plan(RECORDING_WARN_FREE_BYTES - 1, &mut latch),
            DiskGuardAction::Warn { .. }
        ));
        // The hard-floor stop is a DISTINCT event: it still fires even though
        // a warn already did — a user who ignored the warn is still pinged.
        assert_eq!(
            plan(RECORDING_MIN_FREE_BYTES - 1, &mut latch),
            DiskGuardAction::Stop {
                message: "Recording stopped — low disk".to_owned(),
            }
        );
        assert!(latch.stopped);
        // Post-stop: always None, never a re-issued stop.
        assert_eq!(
            plan(RECORDING_MIN_FREE_BYTES - 1, &mut latch),
            DiskGuardAction::None
        );
    }

    #[test]
    fn plan_disk_guard_sudden_drop_plans_the_stop_only() {
        // A plunge straight past both thresholds in one tick emits only the
        // Stop — the warn is skipped, not queued.
        let mut latch = DiskGuardLatch::default();
        assert!(matches!(
            plan(RECORDING_MIN_FREE_BYTES - 1, &mut latch),
            DiskGuardAction::Stop { .. }
        ));
        assert!(!latch.warned, "the skipped warn is never latched");
        assert_eq!(plan(0, &mut latch), DiskGuardAction::None);
    }

    #[test]
    fn plan_disk_guard_post_stop_is_always_none_whatever_the_band() {
        // Once stopped, even a recovered volume (back in the warn or healthy
        // band) never resurrects the guard mid-session.
        let mut latch = DiskGuardLatch {
            warned: false,
            stopped: true,
        };
        assert_eq!(plan(0, &mut latch), DiskGuardAction::None);
        assert_eq!(
            plan(RECORDING_WARN_FREE_BYTES - 1, &mut latch),
            DiskGuardAction::None
        );
        assert_eq!(plan(u64::MAX, &mut latch), DiskGuardAction::None);
        assert!(!latch.warned, "post-stop ticks never latch a late warn");
    }

    #[test]
    fn plan_disk_guard_failed_probe_reads_as_plenty() {
        // Fail-open: the shell reports a probe error as `u64::MAX`, which the
        // policy classifies as healthy — never a warn or stop on a failed stat.
        let mut latch = DiskGuardLatch::default();
        assert_eq!(plan(u64::MAX, &mut latch), DiskGuardAction::None);
        assert_eq!(latch, DiskGuardLatch::default());
    }

    #[test]
    fn capture_target_application_round_trips() {
        // Story 19.1: the manifest's application `CaptureTarget` serializes to
        // `{kind:"application",bundleId,pid}` (no `displayId`) and round-trips.
        let target = CaptureTarget::application("com.apple.Safari".to_owned(), 501);
        let value = serde_json::to_value(&target).expect("serialize");
        assert_eq!(value["kind"], "application");
        assert_eq!(value["bundleId"], "com.apple.Safari");
        assert_eq!(value["pid"], 501);
        assert!(
            value.get("displayId").is_none(),
            "an application target omits displayId"
        );
        let parsed: CaptureTarget = serde_json::from_value(value).expect("round-trip");
        assert_eq!(parsed, target);

        // The display target stays compatible: `kind:"display"`, no app fields.
        let display = CaptureTarget::display(Some(3));
        let value = serde_json::to_value(&display).expect("serialize");
        assert_eq!(value["kind"], "display");
        assert_eq!(value["displayId"], 3);
        assert!(value.get("bundleId").is_none());
        assert!(value.get("pid").is_none());
        assert_eq!(
            serde_json::from_value::<CaptureTarget>(value).expect("round-trip"),
            display
        );
    }

    // --- Screen Recording pre-flight (Story 16.5) ----------------------------

    #[test]
    fn resolve_screen_recording_access_covers_every_branch() {
        use ScreenRecordingAccess as A;
        use TccPermission as P;
        // Granted wins regardless of the session flag.
        assert_eq!(
            resolve_screen_recording_access(P::Granted, false),
            A::Granted
        );
        assert_eq!(
            resolve_screen_recording_access(P::Granted, true),
            A::Granted
        );
        // An (already-confirmed) denial is a denial regardless of the flag.
        assert_eq!(resolve_screen_recording_access(P::Denied, false), A::Denied);
        assert_eq!(resolve_screen_recording_access(P::Denied, true), A::Denied);
        // Undetermined: the flag decides — prompt still available vs spent.
        assert_eq!(
            resolve_screen_recording_access(P::NotDetermined, false),
            A::NotYetRequested
        );
        assert_eq!(
            resolve_screen_recording_access(P::NotDetermined, true),
            A::Denied
        );
    }

    // --- Mic/Camera pre-flight legs (Story 20.2) ------------------------------

    #[test]
    fn resolve_source_access_maps_the_av_tristate_directly() {
        use ScreenRecordingAccess as A;
        use TccPermission as P;
        // A true tri-state needs no session flag: the mapping is direct.
        assert_eq!(resolve_source_access(P::Granted), A::Granted);
        assert_eq!(resolve_source_access(P::Denied), A::Denied);
        // Not determined ⇒ the OS prompt is still available.
        assert_eq!(resolve_source_access(P::NotDetermined), A::NotYetRequested);
    }

    #[test]
    fn resolve_recording_permission_gates_can_start_over_every_leg_combination() {
        use ScreenRecordingAccess as A;
        // The full matrix: screen × mic leg × camera leg, where each source leg
        // is None (disabled) or one of the three enabled states. can_start iff
        // screen is Granted and every enabled leg is Granted.
        let legs = [
            None,
            Some(A::Granted),
            Some(A::NotYetRequested),
            Some(A::Denied),
        ];
        for screen in [A::Granted, A::NotYetRequested, A::Denied] {
            for microphone in legs {
                for camera in legs {
                    let vm = resolve_recording_permission(screen, microphone, camera);
                    // The legs pass through untouched (the rows render them).
                    assert_eq!(vm.screen_recording, screen);
                    assert_eq!(vm.microphone, microphone);
                    assert_eq!(vm.camera, camera);
                    let expected = screen == A::Granted
                        && microphone.unwrap_or(A::Granted) == A::Granted
                        && camera.unwrap_or(A::Granted) == A::Granted;
                    assert_eq!(
                        vm.can_start, expected,
                        "screen={screen:?} mic={microphone:?} camera={camera:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn resolve_recording_permission_blocker_scenarios_match_the_io_matrix() {
        use ScreenRecordingAccess as A;
        // Both sources disabled: screen alone decides (the 16.5 behavior).
        assert!(resolve_recording_permission(A::Granted, None, None).can_start);
        // An enabled-but-not-granted mic blocks Start (denied or not requested).
        assert!(!resolve_recording_permission(A::Granted, Some(A::Denied), None).can_start);
        assert!(
            !resolve_recording_permission(A::Granted, Some(A::NotYetRequested), None).can_start
        );
        // An enabled-but-denied camera blocks Start even with screen+mic green
        // (the frontend names Camera — the lowest-priority blocker last).
        assert!(
            !resolve_recording_permission(A::Granted, Some(A::Granted), Some(A::Denied)).can_start
        );
        // Screen denied blocks regardless of green source legs (the frontend
        // names Screen Recording first — highest priority).
        assert!(
            !resolve_recording_permission(A::Denied, Some(A::Granted), Some(A::Granted)).can_start
        );
        // All three green: Start unlocks.
        assert!(
            resolve_recording_permission(A::Granted, Some(A::Granted), Some(A::Granted)).can_start
        );
    }

    #[test]
    fn parse_request_screen_recording_result_reads_granted() {
        assert!(
            parse_request_screen_recording_result(r#"{"id":3,"result":{"granted":true}}"#)
                .expect("granted true")
        );
        assert!(
            !parse_request_screen_recording_result(r#"{"id":3,"result":{"granted":false}}"#)
                .expect("granted false")
        );
    }

    #[test]
    fn parse_request_screen_recording_result_surfaces_protocol_faults() {
        // Non-JSON, missing result, sidecar error answer, missing/mistyped
        // `granted` — all surface RecordingError::Protocol, never a panic.
        let cases = [
            "not json",
            r#"{"id":3}"#,
            r#"{"id":3,"error":{"code":"unknownMethod","message":"nope"}}"#,
            r#"{"id":3,"result":{}}"#,
            r#"{"id":3,"result":{"granted":"yes"}}"#,
            r#"{"id":3,"result":"granted"}"#,
        ];
        for line in cases {
            assert!(
                matches!(
                    parse_request_screen_recording_result(line),
                    Err(RecordingError::Protocol(_))
                ),
                "line {line:?} must surface a Protocol error"
            );
        }
    }

    #[test]
    fn response_id_extracts_only_id_carrying_lines() {
        assert_eq!(response_id(CAPABILITIES_RESPONSE), Some(1));
        assert_eq!(response_id(SOURCES_RESPONSE), Some(2));
        assert_eq!(
            response_id(r#"{"id":9,"error":{"code":"x","message":"y"}}"#),
            Some(9)
        );
        // Unsolicited events, garbage, blanks → None (the awaiting reader skips them).
        assert_eq!(
            response_id(r#"{"event":"state","state":"recording"}"#),
            None
        );
        assert_eq!(response_id("garbage"), None);
        assert_eq!(response_id(""), None);
        assert_eq!(response_id(r#"{"id":"not-a-number"}"#), None);
    }

    #[test]
    fn parse_capabilities_result_maps_the_wire_to_the_vm() {
        let vm = parse_capabilities_result(CAPABILITIES_RESPONSE).expect("healthy response");
        assert_eq!(vm.protocol_version, PROTOCOL_VERSION);
        assert_eq!(vm.macos_version, "15.5.0");
        assert!(vm.features.system_audio);
        assert!(!vm.features.microphone);
        assert!(!vm.features.camera);
        assert_eq!(vm.screen_recording, TccPermission::Granted);
        assert_eq!(vm.microphone, TccPermission::NotDetermined);
        assert_eq!(vm.camera, TccPermission::NotDetermined);
    }

    #[test]
    fn parse_capabilities_result_surfaces_protocol_faults() {
        // Non-JSON, missing result, sidecar error answer, malformed fields — all
        // surface RecordingError::Protocol, never a panic.
        let cases = [
            "not json",
            r#"{"id":1}"#,
            r#"{"id":1,"error":{"code":"unknownMethod","message":"nope"}}"#,
            r#"{"id":1,"result":{}}"#,
            r#"{"id":1,"result":{"protocolVersion":"one","macos":"15.5.0"}}"#,
            r#"{"id":1,"result":{"protocolVersion":1,"macos":"15.5.0","features":{"systemAudio":true,"microphone":false,"camera":false},"permissions":{"screenRecording":"maybe","microphone":"notDetermined","camera":"notDetermined"}}}"#,
        ];
        for line in cases {
            assert!(
                matches!(
                    parse_capabilities_result(line),
                    Err(RecordingError::Protocol(_))
                ),
                "line {line:?} must surface a Protocol error"
            );
        }
    }

    #[test]
    fn parse_sources_result_maps_the_wire_to_the_vm() {
        let vm = parse_sources_result(SOURCES_RESPONSE).expect("healthy response");
        assert_eq!(vm.displays.len(), 1);
        assert_eq!(vm.displays[0].id, 1);
        assert_eq!(vm.displays[0].width, 3456);
        assert_eq!(vm.displays[0].height, 2234);
        assert!(vm.displays[0].is_main);
        // Real applications with icons (Story 19.1): name/pid/bundleId + an
        // `Option` icon data-URI (`None` when the sidecar reported `null`).
        assert_eq!(vm.applications.len(), 2);
        assert_eq!(vm.applications[0].bundle_id, "com.apple.Safari");
        assert_eq!(vm.applications[0].name, "Safari");
        assert_eq!(vm.applications[0].pid, 501);
        assert_eq!(
            vm.applications[0].icon.as_deref(),
            Some("data:image/png;base64,iVBORw0KGgo=")
        );
        assert_eq!(vm.applications[1].pid, 777);
        assert!(vm.applications[1].icon.is_none());
        assert!(vm.microphones.is_empty());
        assert!(vm.cameras.is_empty());
    }

    #[test]
    fn parse_sources_result_surfaces_protocol_faults() {
        let cases = [
            "not json",
            r#"{"id":2}"#,
            r#"{"id":2,"error":{"code":"boom","message":"broken"}}"#,
            r#"{"id":2,"result":{"displays":"not-a-list"}}"#,
            r#"{"id":2,"result":{"displays":[]}}"#, // missing the other lists
        ];
        for line in cases {
            assert!(
                matches!(parse_sources_result(line), Err(RecordingError::Protocol(_))),
                "line {line:?} must surface a Protocol error"
            );
        }
    }

    #[test]
    fn protocol_version_match_proceeds_mismatch_is_unsupported() {
        assert!(verify_protocol_version(PROTOCOL_VERSION).is_ok());
        let err = verify_protocol_version(PROTOCOL_VERSION + 1)
            .expect_err("a version skew must be rejected");
        match err {
            CoreError::Unsupported(message) => {
                assert!(
                    message.contains("protocol version 2"),
                    "message must name the reported version, got: {message}"
                );
            }
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn response_protocol_version_extracts_before_shape_validation() {
        // The healthy v1 response yields its version.
        assert_eq!(
            response_protocol_version(CAPABILITIES_RESPONSE).expect("v1 version"),
            1
        );
        // A future/shape-changed response still yields its version WITHOUT needing
        // the v1 `features`/`permissions` shape — this is what lets the handshake
        // report Unsupported (not Protocol) for a version bump that changed shape.
        assert_eq!(
            response_protocol_version(
                r#"{"id":1,"result":{"protocolVersion":2,"capabilities":{"x":1}}}"#
            )
            .expect("v2 version despite changed shape"),
            2
        );
        // A sidecar error answer or a missing/mistyped version is a Protocol fault
        // (the version cannot be negotiated at all).
        for line in [
            r#"{"id":1,"error":{"code":"unknownMethod","message":"nope"}}"#,
            r#"{"id":1,"result":{}}"#,
            r#"{"id":1,"result":{"protocolVersion":"two"}}"#,
            "not json",
        ] {
            assert!(
                matches!(
                    response_protocol_version(line),
                    Err(RecordingError::Protocol(_))
                ),
                "line {line:?} must surface a Protocol fault"
            );
        }
    }

    // --- FakeRecorder + drive_session --------------------------------------

    /// A scripted [`Recorder`]: replays a fixed event sequence through `on_event`,
    /// then resolves `Ok(())` (a clean stream end). Mirrors `FakeBbctlRunner`.
    struct FakeRecorder {
        available: bool,
        events: Mutex<Vec<RecordingEvent>>,
    }

    impl FakeRecorder {
        fn new(available: bool, events: Vec<RecordingEvent>) -> Self {
            Self {
                available,
                events: Mutex::new(events),
            }
        }
    }

    /// A canned, protocol-matching capabilities VM for the fake port.
    fn canned_capabilities() -> RecordingCapabilitiesVm {
        RecordingCapabilitiesVm {
            protocol_version: PROTOCOL_VERSION,
            macos_version: "15.5.0".to_owned(),
            features: keeper_core::vm::RecordingFeaturesVm {
                system_audio: true,
                microphone: false,
                camera: false,
            },
            screen_recording: TccPermission::Granted,
            microphone: TccPermission::NotDetermined,
            camera: TccPermission::NotDetermined,
        }
    }

    /// A canned sources VM for the fake port (one display, deferred lists empty).
    fn canned_sources() -> RecordingSourcesVm {
        RecordingSourcesVm {
            displays: vec![keeper_core::vm::RecordingDisplayVm {
                id: 1,
                width: 3456,
                height: 2234,
                is_main: true,
                pixel_width: 3456,
                pixel_height: 2234,
            }],
            applications: vec![],
            microphones: vec![],
            cameras: vec![],
        }
    }

    impl Recorder for FakeRecorder {
        fn is_available(&self) -> bool {
            self.available
        }

        async fn run_session(
            &self,
            _params: SessionParams,
            _stop: impl Future<Output = ()> + Send + 'static,
            mut on_event: Box<dyn FnMut(RecordingEvent) + Send>,
        ) -> Result<(), CoreError> {
            let events = std::mem::take(&mut *self.events.lock().expect("events lock"));
            for event in events {
                on_event(event);
            }
            Ok(())
        }

        async fn get_capabilities(&self) -> Result<RecordingCapabilitiesVm, CoreError> {
            if !self.available {
                return Err(CoreError::Unsupported(
                    "keeper-rec is not available".to_owned(),
                ));
            }
            Ok(canned_capabilities())
        }

        async fn list_sources(&self) -> Result<RecordingSourcesVm, CoreError> {
            if !self.available {
                return Err(CoreError::Unsupported(
                    "keeper-rec is not available".to_owned(),
                ));
            }
            Ok(canned_sources())
        }

        async fn request_screen_recording(&self) -> Result<bool, CoreError> {
            if !self.available {
                return Err(CoreError::Unsupported(
                    "keeper-rec is not available".to_owned(),
                ));
            }
            // Canned grant — the fake port answers the wire, it never fakes TCC.
            Ok(true)
        }

        async fn request_microphone(&self) -> Result<TccPermission, CoreError> {
            if !self.available {
                return Err(CoreError::Unsupported(
                    "keeper-rec is not available".to_owned(),
                ));
            }
            // Canned grant — the fake port answers the wire, it never fakes TCC.
            Ok(TccPermission::Granted)
        }

        async fn request_camera(&self) -> Result<TccPermission, CoreError> {
            if !self.available {
                return Err(CoreError::Unsupported(
                    "keeper-rec is not available".to_owned(),
                ));
            }
            // Canned grant — the fake port answers the wire, it never fakes TCC.
            Ok(TccPermission::Granted)
        }
    }

    /// Canned params for the fake port (never touch the filesystem).
    fn test_params() -> SessionParams {
        SessionParams {
            output_path: "/tmp/keeper-test.mov".to_owned(),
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
        }
    }

    fn state_collector() -> (
        impl FnMut(SessionState) + Send,
        Arc<Mutex<Vec<SessionState>>>,
    ) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink_seen = seen.clone();
        let sink = move |state: SessionState| {
            sink_seen.lock().expect("seen lock").push(state);
        };
        (sink, seen)
    }

    #[tokio::test]
    async fn drive_session_full_lifecycle_returns_finalized() {
        let recorder = FakeRecorder::new(
            true,
            vec![
                RecordingEvent::PreflightStarted,
                RecordingEvent::CaptureStarted,
                RecordingEvent::SegmentRotating,
                RecordingEvent::CaptureStarted,
                RecordingEvent::Stopping,
                RecordingEvent::Finalized,
            ],
        );
        let (on_state, seen) = state_collector();
        let terminal = drive_session(&recorder, test_params(), std::future::pending(), on_state)
            .await
            .expect("clean lifecycle");
        assert_eq!(terminal, SessionState::Finalized);
        assert_eq!(
            *seen.lock().expect("seen lock"),
            vec![
                SessionState::Preflight,
                SessionState::Recording,
                SessionState::Rotating,
                SessionState::Recording,
                SessionState::Stopping,
                SessionState::Finalized,
            ]
        );
    }

    #[tokio::test]
    async fn drive_session_failure_branch_returns_failed() {
        let recorder = FakeRecorder::new(
            true,
            vec![
                RecordingEvent::PreflightStarted,
                RecordingEvent::CaptureStarted,
                RecordingEvent::Failed {
                    message: "capture died".to_owned(),
                },
            ],
        );
        let (on_state, _seen) = state_collector();
        let terminal = drive_session(&recorder, test_params(), std::future::pending(), on_state)
            .await
            .expect("failure branch is not a drive error");
        assert_eq!(terminal, SessionState::Failed);
    }

    #[tokio::test]
    async fn drive_session_recovered_branch_returns_recovered() {
        let recorder = FakeRecorder::new(
            true,
            vec![
                RecordingEvent::PreflightStarted,
                RecordingEvent::CaptureStarted,
                RecordingEvent::Stopping,
                RecordingEvent::Recovered,
            ],
        );
        let (on_state, _seen) = state_collector();
        let terminal = drive_session(&recorder, test_params(), std::future::pending(), on_state)
            .await
            .expect("recovered branch");
        assert_eq!(terminal, SessionState::Recovered);
    }

    #[tokio::test]
    async fn drive_session_surfaces_illegal_transition_error() {
        // An illegal first event (segmentClosed while Idle) surfaces as a
        // CoreError::Recording, not a silent state adoption.
        let recorder = FakeRecorder::new(true, vec![segment_closed(0)]);
        let (on_state, _seen) = state_collector();
        let err = drive_session(&recorder, test_params(), std::future::pending(), on_state)
            .await
            .expect_err("illegal transition must surface");
        assert!(matches!(
            err,
            CoreError::Recording(RecordingError::IllegalTransition { .. })
        ));
    }

    #[tokio::test]
    async fn fake_recorder_answers_the_new_port_methods() {
        let recorder = FakeRecorder::new(true, vec![]);
        let capabilities = recorder.get_capabilities().await.expect("canned VM");
        assert_eq!(capabilities, canned_capabilities());
        let sources = recorder.list_sources().await.expect("canned VM");
        assert_eq!(sources, canned_sources());
        assert!(recorder
            .request_screen_recording()
            .await
            .expect("canned grant outcome"));
        assert_eq!(
            recorder.request_camera().await.expect("canned tri-state"),
            TccPermission::Granted
        );

        let unavailable = FakeRecorder::new(false, vec![]);
        assert!(matches!(
            unavailable.get_capabilities().await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            unavailable.list_sources().await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            unavailable.request_screen_recording().await,
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            unavailable.request_camera().await,
            Err(CoreError::Unsupported(_))
        ));
    }

    // --- session folder, manifest.json & segment ledger (Story 17.2) --------

    /// A fresh, uniquely-named temp dir path under `std::env::temp_dir()` that
    /// does NOT yet exist (the code under test creates it). Uniqueness comes
    /// from a per-test label + a static counter — deliberately no process id
    /// (the dependency firewall bans process APIs from this file, tests
    /// included); a leftover dir from an aborted prior run is removed first.
    pub(super) fn fresh_temp_dir(label: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("keeper-story-17-2-{label}-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The Epic 17 device set: system audio on, microphone/camera constant off.
    fn test_devices() -> SessionDevices {
        SessionDevices {
            system_audio: true,
            microphone: false,
            camera: false,
        }
    }

    /// Create a session folder + initial manifest at `folder`.
    pub(super) fn test_manifest(folder: std::path::PathBuf) -> SessionManifest {
        SessionManifest::create(folder, CaptureTarget::display(None), test_devices())
            .expect("create session folder + initial manifest")
    }

    /// Shorthand for the expected reconciled entry shape (no PTS bounds — the
    /// shape a disk-only rebuild produces when the event-fed ledger had none).
    fn screen_entry(index: u32, file: &str, bytes: u64) -> SegmentEntry {
        SegmentEntry {
            index,
            file: file.to_owned(),
            bytes,
            track: "screen".to_owned(),
            pts_start: None,
            pts_end: None,
        }
    }

    /// Shorthand for an event-fed entry carrying the Story 17.4 host-clock
    /// PTS bounds.
    fn screen_entry_with_bounds(
        index: u32,
        file: &str,
        bytes: u64,
        pts_start: f64,
        pts_end: f64,
    ) -> SegmentEntry {
        SegmentEntry {
            pts_start: Some(pts_start),
            pts_end: Some(pts_end),
            ..screen_entry(index, file, bytes)
        }
    }

    #[test]
    fn manifest_status_maps_states_to_the_persisted_status() {
        for state in [
            SessionState::Idle,
            SessionState::Preflight,
            SessionState::Recording,
            SessionState::Rotating,
            SessionState::Stopping,
        ] {
            assert_eq!(ManifestStatus::from_state(state), ManifestStatus::Recording);
        }
        assert_eq!(
            ManifestStatus::from_state(SessionState::Finalized),
            ManifestStatus::Finalized
        );
        assert_eq!(
            ManifestStatus::from_state(SessionState::Recovered),
            ManifestStatus::Recovered
        );
        assert_eq!(
            ManifestStatus::from_state(SessionState::Failed),
            ManifestStatus::Failed
        );
    }

    #[test]
    fn manifest_create_writes_the_initial_recording_shape() {
        let folder = fresh_temp_dir("shape");
        let manifest = test_manifest(folder.clone());
        let raw = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("parseable manifest");
        assert_eq!(value["version"], MANIFEST_VERSION);
        assert_eq!(value["session"], manifest.session.as_str());
        assert!(
            manifest.session.starts_with("keeper-story-17-2-shape"),
            "session is the folder basename"
        );
        assert_eq!(value["status"], "recording");
        assert_eq!(value["captureTarget"]["kind"], "display");
        assert!(value["captureTarget"]["displayId"].is_null());
        assert_eq!(value["devices"]["systemAudio"], true);
        assert_eq!(value["devices"]["microphone"], false);
        assert_eq!(value["devices"]["camera"], false);
        assert_eq!(value["segments"], serde_json::json!([]));
        // Round-trip: the persisted JSON deserializes back to the same data
        // (the folder path is runtime-only and deliberately not persisted).
        let parsed: SessionManifest = serde_json::from_str(&raw).expect("round-trip");
        assert_eq!(parsed.version, manifest.version);
        assert_eq!(parsed.session, manifest.session);
        assert_eq!(parsed.status, ManifestStatus::Recording);
        assert_eq!(parsed.capture_target, manifest.capture_target);
        assert_eq!(parsed.devices, manifest.devices);
        assert_eq!(parsed.segments, manifest.segments);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn segment_index_from_stem_reads_the_trailing_numeric_run() {
        assert_eq!(segment_index_from_stem("screen-0000"), Some(0));
        assert_eq!(segment_index_from_stem("screen-0042"), Some(42));
        assert_eq!(segment_index_from_stem("clip7"), Some(7));
        assert_eq!(segment_index_from_stem("notes"), None);
        assert_eq!(segment_index_from_stem(""), None);
        // A run that overflows u32 is not an index — the file is a stray.
        assert_eq!(segment_index_from_stem("screen-99999999999999999999"), None);
    }

    #[test]
    fn write_is_atomic_temp_then_rename_and_stays_parseable() {
        let folder = fresh_temp_dir("atomic");
        let mut manifest = test_manifest(folder.clone());
        manifest.record_segment(screen_entry(0, "screen-0000.mov", 123));
        manifest.write().expect("atomic rewrite");
        assert!(
            !folder.join(".manifest.json.tmp").exists(),
            "the sibling temp file must be renamed over manifest.json"
        );
        let raw = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk");
        let parsed: SessionManifest = serde_json::from_str(&raw).expect("always parseable");
        assert_eq!(
            parsed.segments,
            vec![screen_entry(0, "screen-0000.mov", 123)]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_failed_write_removes_its_temp_so_a_failed_start_can_unwind_the_leaf() {
        use std::os::unix::fs::PermissionsExt;
        let folder = fresh_temp_dir("write-fail-temp");
        // The leaf as a start has just created it: empty, with the initial
        // manifest still to be written.
        std::fs::create_dir_all(&folder).expect("the leaf directory");
        let manifest = SessionManifest {
            version: MANIFEST_VERSION,
            session: "keeper-rec unwind".to_owned(),
            status: ManifestStatus::Recording,
            capture_target: CaptureTarget::display(None),
            devices: test_devices(),
            segments: Vec::new(),
            meta: None,
            started_at: None,
            ended_at: None,
            microphone_silent_seconds: None,
            outside: None,
            folder: folder.clone(),
        };
        // Stand in for the disk that fills mid-write: `fs::write` fails on the
        // temp file, at the same line an ENOSPC would, with a residue in the
        // folder. (Read-only is the portable way to fail that one open; the
        // branch under test is the same either way.)
        let tmp = folder.join(".manifest.json.tmp");
        std::fs::write(&tmp, b"a partial write").expect("temp residue");
        let mut perms = std::fs::metadata(&tmp)
            .expect("temp metadata")
            .permissions();
        perms.set_mode(0o444);
        std::fs::set_permissions(&tmp, perms).expect("read-only temp");

        let error = manifest.write().expect_err("the temp write must fail");
        assert!(
            matches!(&error, RecordingError::ManifestIo(message)
                if message.starts_with("write manifest temp file")),
            "the caller sees the write's own failure, never the cleanup's: {error:?}"
        );
        assert!(!tmp.exists(), "a failed write must clean its own temp file");
        // Which is the whole point: story 40.3's failed-start unwind is
        // `remove_dir` on the leaf (never `remove_dir_all` on a folder the user
        // chose), so a leftover dotfile would make the unwind a silent no-op
        // and strand the leaf plus every directory the template nested it
        // under.
        std::fs::remove_dir(&folder)
            .expect("the leaf is empty again, so the unwind's `remove_dir` succeeds");
    }

    #[test]
    fn create_refuses_an_existing_folder() {
        let folder = fresh_temp_dir("existing");
        std::fs::create_dir_all(&folder).expect("pre-existing folder");
        let result =
            SessionManifest::create(folder.clone(), CaptureTarget::display(None), test_devices());
        assert!(
            matches!(result, Err(RecordingError::SessionFolderExists)),
            "a prior session's folder must never be adopted, and the refusal must be the \
             retryable typed signal rather than an opaque IO error"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn create_with_meta_reports_an_existing_folder_as_the_retry_signal() {
        let folder = fresh_temp_dir("existing-meta");
        std::fs::create_dir_all(&folder).expect("pre-existing folder");
        let result = SessionManifest::create_with_meta(
            folder.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(
                    "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM0000000000000000000A".to_owned(),
                ),
                ..SessionMeta::default()
            }),
            Some("2026-08-06T15:36:22+02:00".to_owned()),
        );
        // `SessionFolderExists`, NOT `ManifestIo`: the shell reads this as "that
        // `{seq}` ordinal is taken" and re-renders, so it must be typed apart
        // from a real filesystem failure.
        match result {
            Err(RecordingError::SessionFolderExists) => {}
            other => panic!("expected SessionFolderExists, got {other:?}"),
        }
        // The refusal never adopted the folder: no manifest was written into it.
        assert!(
            !folder.join("manifest.json").exists(),
            "a refused create must leave the pre-existing folder untouched"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_carrying_only_a_session_id_round_trips_and_stays_path_free() {
        let folder = fresh_temp_dir("session-id");
        let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM11111111111111111111".to_owned();
        let manifest = SessionManifest::create_with_meta(
            folder.clone(),
            CaptureTarget::display(None),
            test_devices(),
            // The untitled case: the `meta` block exists purely to carry the
            // identity — every user-supplied field is absent.
            Some(SessionMeta {
                session_id: Some(session_id.clone()),
                ..SessionMeta::default()
            }),
            None,
        )
        .expect("create session folder + initial manifest");
        assert_eq!(manifest.version, MANIFEST_VERSION, "additive on the wire");

        let raw = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("parseable manifest");
        assert_eq!(
            value["meta"]["sessionId"], session_id,
            "the identity serializes as camelCase `sessionId`"
        );
        // Only the identity is written — the absent free-text fields are omitted.
        let meta_keys: Vec<&String> = value["meta"]
            .as_object()
            .expect("meta object")
            .keys()
            .collect();
        assert_eq!(meta_keys, vec!["sessionId"]);
        // The manifest stays portable: the destination root appears nowhere.
        assert!(
            !raw.contains(folder.to_string_lossy().as_ref()),
            "the serialized manifest must contain no absolute path, got: {raw}"
        );

        let loaded = SessionManifest::load(&folder).expect("load round-trip");
        assert_eq!(
            loaded.meta,
            Some(SessionMeta {
                session_id: Some(session_id),
                ..SessionMeta::default()
            })
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn retitle_mints_a_meta_block_on_a_manifest_that_has_none() {
        let folder = fresh_temp_dir("retitle-mint");
        let mut manifest = test_manifest(folder.clone());
        assert!(
            manifest.meta.is_none(),
            "the fixture must be a pre-40.3 manifest with no meta block at all"
        );
        let before: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk"),
        )
        .expect("parseable manifest");

        manifest.retitle(Some("  Standup  ".to_owned()));
        manifest.write().expect("rewrite the retitled manifest");
        let loaded = SessionManifest::load(&folder).expect("load round-trip");

        // The block was minted to hold the (trimmed) title rather than the
        // title being dropped on the floor — and it holds nothing else.
        assert_eq!(
            loaded.meta,
            Some(SessionMeta {
                title: Some("Standup".to_owned()),
                ..SessionMeta::default()
            })
        );
        let mut after: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk"),
        )
        .expect("parseable manifest");
        assert_eq!(after["meta"]["title"], "Standup");
        // Strip the one key the retitle owns: everything else is untouched.
        after
            .as_object_mut()
            .expect("manifest object")
            .remove("meta");
        assert_eq!(
            after, before,
            "a retitle rewrites the title and nothing else"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn retitle_clears_the_title_and_leaves_the_identity_alone() {
        let folder = fresh_temp_dir("retitle-clear");
        let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM22222222222222222222".to_owned();
        let mut manifest = SessionManifest::create_with_meta(
            folder.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(session_id.clone()),
                title: Some("Retro".to_owned()),
                ..SessionMeta::default()
            }),
            None,
        )
        .expect("create session folder + initial manifest");

        // `None` and an all-whitespace title are the same instruction: clear
        // it. "Untitled" has exactly one representation, the absent field, so
        // both re-render to the folder an untitled session would have got.
        for cleared in [None, Some("   ".to_owned())] {
            manifest.retitle(Some("Retro".to_owned()));
            manifest.retitle(cleared);
            manifest.write().expect("rewrite the cleared manifest");
            let loaded = SessionManifest::load(&folder).expect("load round-trip");
            assert_eq!(
                loaded.meta,
                Some(SessionMeta {
                    session_id: Some(session_id.clone()),
                    ..SessionMeta::default()
                }),
                "clearing drops the title and leaves the identity byte-identical"
            );
            let raw = std::fs::read_to_string(folder.join("manifest.json")).expect("on disk");
            assert!(
                !raw.contains("\"title\""),
                "a cleared title is omitted from the wire, got: {raw}"
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn edit_details_reaches_every_field_of_the_manifest_on_disk() {
        let folder = fresh_temp_dir("edit-details-all");
        let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM44444444444444444444".to_owned();
        let mut manifest = SessionManifest::create_with_meta(
            folder.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(session_id.clone()),
                title: Some("Retro".to_owned()),
                participants: Some("Ada".to_owned()),
                note: Some("first pass".to_owned()),
                tags: Some(vec!["old".to_owned()]),
                custom: Some(vec![SessionMetaField {
                    name: "Ticket".to_owned(),
                    value: "KPR-1".to_owned(),
                }]),
                linked_note: None,
                unlocked: false,
            }),
            None,
        )
        .expect("create session folder + initial manifest");

        // Two custom rows and two tags, deliberately: a mutant that keeps only
        // the first element of either collection passes every single-item
        // fixture, and there is nothing in the shape of such a manifest that
        // says anything went missing.
        manifest.edit_details(&SessionMetaInput {
            title: Some("ignored — the title moves the folder, retitle owns it"),
            participants: Some("  Ada, Grace  "),
            note: Some("  second pass  "),
            tags: Some(" Client/Acme , acme ,, "),
            custom: &[
                SessionMetaField {
                    name: "  Ticket ".to_owned(),
                    value: " KPR-123 ".to_owned(),
                },
                SessionMetaField {
                    name: "Room".to_owned(),
                    value: String::new(),
                },
                SessionMetaField {
                    name: "   ".to_owned(),
                    value: "nameless".to_owned(),
                },
            ],
        });
        manifest.write().expect("rewrite the edited manifest");

        // Asserted on the FILE, re-read from disk, not on the struct that was
        // mutated in memory: the story's promise is that an edit lands in
        // `manifest.json`, and a `write` that never happened is invisible to an
        // assertion on `manifest`.
        let loaded = SessionManifest::load(&folder).expect("load round-trip");
        assert_eq!(
            loaded.meta,
            Some(SessionMeta {
                session_id: Some(session_id),
                // Carried, not taken from the input: a details edit is not
                // allowed to change the name the folder is derived from.
                title: Some("Retro".to_owned()),
                participants: Some("Ada, Grace".to_owned()),
                note: Some("second pass".to_owned()),
                // Verbatim tokens (Story 42.5): the manifest says what the user
                // typed, and `Client/Acme` keeps its case here.
                tags: Some(vec!["Client/Acme".to_owned(), "acme".to_owned()]),
                custom: Some(vec![
                    SessionMetaField {
                        name: "Ticket".to_owned(),
                        value: "KPR-123".to_owned(),
                    },
                    SessionMetaField {
                        name: "Room".to_owned(),
                        value: String::new(),
                    },
                ]),
                linked_note: None,
                unlocked: false,
            }),
            "every edited field lands, a nameless custom row is dropped, and a \
             blank custom VALUE is kept"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn edit_details_clears_a_field_the_user_emptied() {
        let folder = fresh_temp_dir("edit-details-clear");
        let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM55555555555555555555".to_owned();
        let mut manifest = SessionManifest::create_with_meta(
            folder.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(session_id.clone()),
                participants: Some("Ada".to_owned()),
                note: Some("keep me?".to_owned()),
                tags: Some(vec!["one".to_owned(), "two".to_owned()]),
                custom: Some(vec![SessionMetaField {
                    name: "Ticket".to_owned(),
                    value: "KPR-1".to_owned(),
                }]),
                ..SessionMeta::default()
            }),
            None,
        )
        .expect("create session folder + initial manifest");

        // The fixture is asserted OPAQUE before it is asserted read away: these
        // four keys are matched as literal JSON below, so the day serde renames
        // one, the absence check would pass for the wrong reason and the struct
        // equality beside it would not notice — it compares fields, not text.
        // Reading them out first is the seam that makes the hollow version of
        // this test impossible to write rather than merely discouraged.
        let before = std::fs::read_to_string(folder.join("manifest.json")).expect("on disk");
        for key in ["participants", "note", "tags", "custom"] {
            assert!(
                before.contains(&format!("\"{key}\"")),
                "the fixture must actually carry {key} for its removal to mean anything, got: {before}"
            );
        }

        // An emptied field is an edit, and it must be able to say "there is
        // nothing here" — otherwise a participant list typed by mistake can
        // never be taken back off a recording.
        manifest.edit_details(&SessionMetaInput {
            participants: Some("   "),
            note: Some(""),
            tags: Some(" , , "),
            custom: &[],
            ..SessionMetaInput::default()
        });
        manifest.write().expect("rewrite the cleared manifest");

        let loaded = SessionManifest::load(&folder).expect("load round-trip");
        assert_eq!(
            loaded.meta,
            Some(SessionMeta {
                session_id: Some(session_id),
                ..SessionMeta::default()
            }),
            "clearing every detail leaves the identity and nothing else"
        );
        let raw = std::fs::read_to_string(folder.join("manifest.json")).expect("on disk");
        for key in ["participants", "note", "tags", "custom"] {
            assert!(
                !raw.contains(&format!("\"{key}\"")),
                "a cleared {key} is omitted from the wire, got: {raw}"
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn edit_details_mints_a_block_only_when_the_edit_says_something() {
        // A pre-40.3 manifest has no `meta` at all. An edit that fills a field
        // must mint one; an edit that fills nothing must not, or every legacy
        // session that someone merely opened the editor on would start
        // serializing an empty object.
        let filled = fresh_temp_dir("edit-details-mint");
        let mut manifest = test_manifest(filled.clone());
        assert!(
            manifest.meta.is_none(),
            "the fixture must be a pre-40.3 manifest with no meta block at all"
        );
        manifest.edit_details(&SessionMetaInput {
            participants: Some("Ada, Grace"),
            ..SessionMetaInput::default()
        });
        manifest.write().expect("rewrite the edited manifest");
        assert_eq!(
            SessionManifest::load(&filled)
                .expect("load round-trip")
                .meta,
            Some(SessionMeta {
                participants: Some("Ada, Grace".to_owned()),
                ..SessionMeta::default()
            })
        );
        let _ = std::fs::remove_dir_all(&filled);

        let empty = fresh_temp_dir("edit-details-no-mint");
        let mut manifest = test_manifest(empty.clone());
        manifest.edit_details(&SessionMetaInput::default());
        manifest.write().expect("rewrite the untouched manifest");
        assert_eq!(
            SessionManifest::load(&empty).expect("load round-trip").meta,
            None,
            "an edit that says nothing mints no block"
        );
        let raw = std::fs::read_to_string(empty.join("manifest.json")).expect("on disk");
        assert!(
            !raw.contains("\"meta\""),
            "no empty meta object reaches the wire, got: {raw}"
        );
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn the_tag_line_round_trips_through_split_and_join() {
        // The editor opens on `tags_line`, the user saves, and `from_input`
        // splits it again. If the two disagree about the separator, every
        // open-and-save grows or eats whitespace — so the fixed point is the
        // property worth pinning, with more than one tag so a join that drops
        // the separator entirely cannot pass.
        let meta = SessionMeta::from_input(
            None,
            &SessionMetaInput {
                tags: Some("Client/Acme, acme, q3"),
                ..SessionMetaInput::default()
            },
        );
        assert_eq!(meta.tags_line(), "Client/Acme, acme, q3");
        let again = SessionMeta::from_input(
            None,
            &SessionMetaInput {
                tags: Some(&meta.tags_line()),
                ..SessionMetaInput::default()
            },
        );
        assert_eq!(again.tags, meta.tags, "open, save, open is a fixed point");
        assert_eq!(
            SessionMeta::default().tags_line(),
            "",
            "a session with no tags opens the field empty, never on a literal 'None'"
        );
    }

    #[test]
    fn rebind_folder_relabels_and_repoints_without_touching_the_identity() {
        let root = fresh_temp_dir("rebind");
        let session_id = "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM33333333333333333333".to_owned();
        let old = root.join("2026").join("2026-08-05 1432");
        let mut manifest = SessionManifest::create_with_meta(
            old.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(session_id.clone()),
                ..SessionMeta::default()
            }),
            Some("2026-08-05T14:32:07+02:00".to_owned()),
        )
        .expect("create session folder + initial manifest");
        assert_eq!(manifest.session, "2026-08-05 1432");

        // The shell moves the folder first; the manifest is told about it
        // afterwards, and then rewritten in its new home.
        let new = root.join("2026").join("2026-08-05 1432 standup");
        std::fs::rename(&old, &new).expect("move the session folder");
        manifest.retitle(Some("Standup".to_owned()));
        manifest.rebind_folder(new.clone());
        manifest.write().expect("rewrite the moved manifest");

        // The runtime path was rebound, not merely the label: the write landed
        // in the NEW folder, and the old one is not there to catch it.
        assert_eq!(manifest.folder(), new.as_path());
        assert!(!old.exists(), "the session no longer lives at its old path");
        let loaded = SessionManifest::load(&new).expect("load from the new folder");
        assert_eq!(
            loaded.session, "2026-08-05 1432 standup",
            "the label follows the basename"
        );
        assert_eq!(
            loaded
                .meta
                .as_ref()
                .and_then(|meta| meta.session_id.as_deref()),
            Some(session_id.as_str()),
            "the identity never moves"
        );
        assert_eq!(
            loaded.meta.as_ref().and_then(|meta| meta.title.as_deref()),
            Some("Standup")
        );
        // The re-render uses the session's own start instant, so it must have
        // ridden along untouched.
        assert_eq!(
            loaded.started_at.as_deref(),
            Some("2026-08-05T14:32:07+02:00")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_retitled_and_rebound_manifest_still_serializes_no_absolute_path() {
        let root = fresh_temp_dir("rebind-portable");
        let old = root.join("2026").join("2026-08-05 1432");
        let mut manifest = SessionManifest::create_with_meta(
            old.clone(),
            CaptureTarget::display(None),
            test_devices(),
            Some(SessionMeta {
                session_id: Some(
                    "01KYDKP6SN2HR4SJBJ9JTBVC2Z-01KYDM44444444444444444444".to_owned(),
                ),
                ..SessionMeta::default()
            }),
            Some("2026-08-05T14:32:07+02:00".to_owned()),
        )
        .expect("create session folder + initial manifest");

        let new = root.join("2026").join("2026-08-05 1432 standup");
        std::fs::rename(&old, &new).expect("move the session folder");
        manifest.retitle(Some("Standup".to_owned()));
        manifest.rebind_folder(new.clone());
        manifest.write().expect("rewrite the moved manifest");

        // Rebinding stores an absolute path in a `#[serde(skip)]` field, and a
        // moved session is exactly when that would leak: the manifest stays
        // portable, carrying the basename label and nothing rooted.
        let raw = std::fs::read_to_string(new.join("manifest.json")).expect("manifest on disk");
        for path in [root.as_path(), old.as_path(), new.as_path()] {
            assert!(
                !raw.contains(path.to_string_lossy().as_ref()),
                "the serialized manifest must contain no absolute path, got: {raw}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reconcile_rebuilds_from_disk_backfills_and_overrides_stale_bytes() {
        let folder = fresh_temp_dir("reconcile");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("segment 0");
        std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 20]).expect("segment 1");
        std::fs::write(folder.join("screen-0002.mov"), vec![0u8; 30]).expect("final segment");
        // Event-fed live view: segment 0 landed with a stale zero size, segment
        // 1's `segmentClosed` was suppressed by a mid-rotation stop (DW-992),
        // and segment 2 is the final segment (never gets a `segmentClosed`).
        manifest.record_segment(screen_entry(0, "screen-0000.mov", 0));
        manifest.reconcile_from_dir().expect("terminal reconcile");
        assert_eq!(
            manifest.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 10), // disk bytes override the stale 0
                screen_entry(1, "screen-0001.mov", 20), // DW-992 backfill
                screen_entry(2, "screen-0002.mov", 30), // final segment included
            ]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn reconcile_preserves_event_fed_pts_bounds_by_index() {
        // Story 17.4 (NFR-22): disk is authoritative for index/file/bytes/track
        // — everything disk CAN observe — but the host-clock PTS bounds exist
        // only in the event-fed ledger (the muxer rebased the files to 0), so
        // the rebuild must carry them over by index and record `None` where no
        // prior entry exists (here: the final segment, which never gets a
        // `segmentClosed`).
        let folder = fresh_temp_dir("bounds");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("segment 0");
        std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 20]).expect("segment 1");
        std::fs::write(folder.join("screen-0002.mov"), vec![0u8; 30]).expect("final segment");
        // Event-fed view: bounds present, but segment 0's bytes are stale.
        manifest.record_segment(screen_entry_with_bounds(
            0,
            "screen-0000.mov",
            0,
            1000.0,
            1029.75,
        ));
        manifest.record_segment(screen_entry_with_bounds(
            1,
            "screen-0001.mov",
            20,
            1029.8,
            1059.5,
        ));
        manifest.reconcile_from_dir().expect("terminal reconcile");
        assert_eq!(
            manifest.segments,
            vec![
                // Disk bytes win; the event-fed host-clock bounds survive.
                screen_entry_with_bounds(0, "screen-0000.mov", 10, 1000.0, 1029.75),
                screen_entry_with_bounds(1, "screen-0001.mov", 20, 1029.8, 1059.5),
                // No prior entry → bounds honestly null, never invented.
                screen_entry(2, "screen-0002.mov", 30),
            ]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn segment_entry_serializes_missing_bounds_as_null_and_reads_old_manifests() {
        // Missing bounds are persisted as explicit `null` (the spec's "recorded
        // as null" — no skip_serializing_if), and a pre-17.4 manifest without
        // the fields still deserializes (tolerant recovery paths).
        let json = serde_json::to_value(screen_entry(0, "screen-0000.mov", 10)).expect("serialize");
        assert!(json["ptsStart"].is_null(), "absent ptsStart must be null");
        assert!(json["ptsEnd"].is_null(), "absent ptsEnd must be null");
        let json = serde_json::to_value(screen_entry_with_bounds(
            1,
            "screen-0001.mov",
            20,
            1000.0,
            1029.75,
        ))
        .expect("serialize");
        assert_eq!(json["ptsStart"], 1000.0);
        assert_eq!(json["ptsEnd"], 1029.75);
        // Pre-17.4 wire shape (no bounds fields at all) → None, never an error.
        let old: SegmentEntry = serde_json::from_str(
            r#"{"index":3,"file":"screen-0003.mov","bytes":7,"track":"screen"}"#,
        )
        .expect("pre-17.4 entry deserializes");
        assert_eq!(old, screen_entry(3, "screen-0003.mov", 7));
    }

    #[test]
    fn reconcile_ingests_both_tracks_and_skips_strays_deterministically() {
        let folder = fresh_temp_dir("strays");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0002.mov"), vec![0u8; 5]).expect("segment 2");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 4]).expect("segment 0");
        // Story 20.1 (FR-73): a camera segment is this session's own track
        // now — ingested with `track:"camera"`, never treated as a stray.
        std::fs::write(folder.join("camera-0000.mov"), vec![0u8; 6]).expect("camera segment 0");
        // Strays that must NOT enter the authoritative ledger:
        std::fs::write(folder.join("extra-0001.mov"), vec![0u8; 6]).expect("wrong prefix");
        std::fs::write(folder.join("notes.mov"), vec![0u8; 7]).expect("no numeric run");
        std::fs::write(folder.join("cover.png"), vec![0u8; 8]).expect("non-mp4");
        std::fs::create_dir(folder.join("screen-0009.mov")).expect("dir masquerading as segment");
        manifest
            .reconcile_from_dir()
            .expect("strays are skipped, never aborting");
        let entries: Vec<(&str, &str)> = manifest
            .segments
            .iter()
            .map(|s| (s.file.as_str(), s.track.as_str()))
            .collect();
        assert_eq!(
            entries,
            vec![
                // (index, file) sort: camera-0000 < screen-0000 at index 0.
                ("camera-0000.mov", "camera"),
                ("screen-0000.mov", "screen"),
                ("screen-0002.mov", "screen"),
            ],
            "screen-####.mov and camera-####.mov enter the ledger disambiguated by track, \
             sorted by (index, file); wrong-prefix / no-run / non-mp4 / directory entries \
             are skipped"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Shorthand for a camera-track ledger entry (Story 20.1).
    fn camera_entry(index: u32, file: &str, bytes: u64) -> SegmentEntry {
        SegmentEntry {
            track: "camera".to_owned(),
            ..screen_entry(index, file, bytes)
        }
    }

    #[test]
    fn reconcile_dual_track_keeps_bounds_per_track_index_without_clobber() {
        // Story 20.1 (FR-73), the one real core hazard: `screen-0000` and
        // `camera-0000` share index 0 by design, so the reconcile snapshot
        // must key the capture-time PTS bounds on the (track, index) PAIR —
        // an index-only key would let one track's bounds clobber the other's.
        let folder = fresh_temp_dir("dual-track");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("screen 0");
        std::fs::write(folder.join("camera-0000.mov"), vec![0u8; 20]).expect("camera 0");
        std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 30]).expect("screen final");
        std::fs::write(folder.join("camera-0001.mov"), vec![0u8; 40]).expect("camera final");
        // Event-fed view: DIFFERENT bounds per track at the same index (the
        // camera anchors a hair after the screen — the real capture shape).
        manifest.record_segment(screen_entry_with_bounds(
            0,
            "screen-0000.mov",
            10,
            1000.0,
            1029.75,
        ));
        manifest.record_segment(SegmentEntry {
            pts_start: Some(1000.02),
            pts_end: Some(1029.77),
            ..camera_entry(0, "camera-0000.mov", 20)
        });
        manifest.reconcile_from_dir().expect("terminal reconcile");
        assert_eq!(
            manifest.segments,
            vec![
                // (index, file) order: camera before screen at each index.
                SegmentEntry {
                    pts_start: Some(1000.02),
                    pts_end: Some(1029.77),
                    ..camera_entry(0, "camera-0000.mov", 20)
                },
                screen_entry_with_bounds(0, "screen-0000.mov", 10, 1000.0, 1029.75),
                // Final segments never got a segmentClosed → honest null
                // bounds per track, no cross-track inheritance.
                camera_entry(1, "camera-0001.mov", 40),
                screen_entry(1, "screen-0001.mov", 30),
            ],
            "both tracks ingest into ONE ledger, bounds preserved per (track, index)"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn reconcile_camera_only_bounds_never_leak_onto_screen() {
        // The clobber regression in its sharpest form: only the CAMERA entry
        // at index 0 carries event-fed bounds. The rebuilt screen-0000 entry
        // must stay honestly null — inheriting the camera's bounds would
        // fabricate a host-clock claim the screen never made.
        let folder = fresh_temp_dir("no-cross-leak");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("screen 0");
        std::fs::write(folder.join("camera-0000.mov"), vec![0u8; 20]).expect("camera 0");
        manifest.record_segment(SegmentEntry {
            pts_start: Some(2000.0),
            pts_end: Some(2030.0),
            ..camera_entry(0, "camera-0000.mov", 20)
        });
        manifest.reconcile_from_dir().expect("terminal reconcile");
        assert_eq!(
            manifest.segments,
            vec![
                SegmentEntry {
                    pts_start: Some(2000.0),
                    pts_end: Some(2030.0),
                    ..camera_entry(0, "camera-0000.mov", 20)
                },
                screen_entry(0, "screen-0000.mov", 10),
            ],
            "bounds keyed on (track, index): the screen twin stays null"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    // --- completion/recovery summary accessors (Story 20.3) -----------------

    #[test]
    fn screen_segment_count_counts_one_for_a_single_segment_session() {
        // The one case the live `segments_closed` rotation counter gets wrong
        // (it reports 0 — no rotation ever closed): a single-segment session
        // has exactly one screen segment on disk and the card must say "1".
        let folder = fresh_temp_dir("summary-single");
        let mut manifest = test_manifest(folder.clone());
        manifest.record_segment(screen_entry(0, "screen-0000.mov", 1_000));
        assert_eq!(manifest.screen_segment_count(), 1);
        assert_eq!(manifest.total_bytes(), 1_000);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn summary_counts_only_screen_segments_but_sums_bytes_across_tracks() {
        // A screen+camera session (Story 20.1): two screen segments and two
        // camera segments. "N segments" counts the screen track only (2), yet
        // "{size}" sums the on-disk bytes of every segment, both tracks.
        let folder = fresh_temp_dir("summary-dual");
        let mut manifest = test_manifest(folder.clone());
        manifest.record_segment(screen_entry(0, "screen-0000.mov", 10));
        manifest.record_segment(camera_entry(0, "camera-0000.mov", 20));
        manifest.record_segment(screen_entry(1, "screen-0001.mov", 30));
        manifest.record_segment(camera_entry(1, "camera-0001.mov", 40));
        assert_eq!(
            manifest.screen_segment_count(),
            2,
            "camera segments excluded"
        );
        assert_eq!(
            manifest.total_bytes(),
            100,
            "bytes summed across both tracks"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    // --- live session bytes (Story 18.1) ------------------------------------

    #[test]
    fn session_bytes_sums_this_sessions_segments_only() {
        let folder = fresh_temp_dir("bytes");
        std::fs::create_dir_all(&folder).expect("session folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("segment 0");
        std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 20]).expect("segment 1");
        // Foreign files that must NOT count (same ownership rule as reconcile):
        std::fs::write(folder.join("manifest.json"), b"{}").expect("manifest");
        std::fs::write(folder.join("camera-0000.mov"), vec![0u8; 40]).expect("future track prefix");
        std::fs::write(folder.join("notes.mov"), vec![0u8; 50]).expect("no numeric run");
        std::fs::create_dir(folder.join("screen-0009.mov")).expect("dir masquerading as segment");
        assert_eq!(session_bytes_on_disk(&folder), 30);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// An audio-only session is measured by its audio, the one being written included,
    /// whichever container it is in; and it is what "Saved N segments" counts.
    #[test]
    fn an_audio_only_session_has_a_size_and_a_count() {
        for extension in ["m4a", "ogg"] {
            let folder = fresh_temp_dir(&format!("bytes-audio-{extension}"));
            let mut manifest = test_manifest(folder.clone());
            std::fs::write(folder.join(format!("audio-0000.{extension}")), [0u8; 10])
                .expect("segment 0");
            std::fs::write(
                folder.join(format!("audio-0001.{extension}.partial")),
                [0u8; 7],
            )
            .expect("segment 1, being written");
            assert_eq!(session_bytes_on_disk(&folder), 17);
            assert_eq!(current_segment_bytes_on_disk(&folder), 7);
            manifest.reconcile_from_dir().expect("ledger");
            assert_eq!(
                manifest.segments.len(),
                1,
                "a partial is never in the ledger"
            );
            assert_eq!(manifest.segments[0].track, "audio");
            assert_eq!(manifest.screen_segment_count(), 1);
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    #[test]
    fn session_bytes_is_zero_for_a_missing_or_empty_folder() {
        // `fresh_temp_dir` returns a path that does NOT exist yet.
        let folder = fresh_temp_dir("bytes-missing");
        assert_eq!(session_bytes_on_disk(&folder), 0, "missing folder is 0");
        std::fs::create_dir_all(&folder).expect("empty session folder");
        assert_eq!(session_bytes_on_disk(&folder), 0, "empty folder is 0");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn session_bytes_reports_a_growing_segments_current_length() {
        // A mid-write current segment reports whatever has reached disk so far
        // — the tray figure grows live, never waiting for `segmentClosed`.
        let folder = fresh_temp_dir("bytes-growing");
        std::fs::create_dir_all(&folder).expect("session folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("first flush");
        assert_eq!(session_bytes_on_disk(&folder), 10);
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 25]).expect("more bytes flushed");
        assert_eq!(session_bytes_on_disk(&folder), 25);
        let _ = std::fs::remove_dir_all(&folder);
    }

    // --- current-segment bytes (Story 18.3) ---------------------------------

    #[test]
    fn current_segment_bytes_is_zero_for_no_segments() {
        // Missing folder, then an empty one, then one holding only foreign files
        // — every case yields 0 (no `screen-####.mov` to measure).
        let folder = fresh_temp_dir("current-none");
        assert_eq!(
            current_segment_bytes_on_disk(&folder),
            0,
            "missing folder is 0"
        );
        std::fs::create_dir_all(&folder).expect("session folder");
        assert_eq!(
            current_segment_bytes_on_disk(&folder),
            0,
            "empty folder is 0"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn current_segment_bytes_reports_a_single_growing_segment() {
        let folder = fresh_temp_dir("current-growing");
        std::fs::create_dir_all(&folder).expect("session folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 123]).expect("segment 0");
        assert_eq!(current_segment_bytes_on_disk(&folder), 123);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn current_segment_bytes_reads_the_highest_index_after_rotation() {
        // Post-rotation: a full `screen-0000.mov` plus a fresh `screen-0001.mov`
        // — the meter tracks the highest index (the open segment), not the total.
        let folder = fresh_temp_dir("current-rotated");
        std::fs::create_dir_all(&folder).expect("session folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 500]).expect("closed segment");
        std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 40]).expect("open segment");
        assert_eq!(current_segment_bytes_on_disk(&folder), 40);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn current_segment_bytes_ignores_foreign_files() {
        // Same ownership rule as `session_bytes_on_disk`: only `screen-####.mov`
        // is measured; a `camera-####.mov` (higher trailing run), a `manifest.json`,
        // a no-run `.mov`, and a directory masquerading as a segment are ignored.
        let folder = fresh_temp_dir("current-foreign");
        std::fs::create_dir_all(&folder).expect("session folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 77]).expect("real segment");
        std::fs::write(folder.join("camera-0009.mov"), vec![0u8; 40]).expect("foreign track");
        std::fs::write(folder.join("manifest.json"), b"{}").expect("manifest");
        std::fs::write(folder.join("notes.mov"), vec![0u8; 50]).expect("no numeric run");
        std::fs::create_dir(folder.join("screen-0009.mov")).expect("dir masquerading as segment");
        assert_eq!(current_segment_bytes_on_disk(&folder), 77);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_skips_an_unreadable_entry_without_aborting() {
        let folder = fresh_temp_dir("unreadable");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 9]).expect("healthy segment");
        // A dangling symlink: `fs::metadata` (which follows links) fails on it,
        // so the entry must be skipped — one bad entry never fails the
        // terminal write.
        std::os::unix::fs::symlink(folder.join("gone.mov"), folder.join("screen-0001.mov"))
            .expect("dangling symlink");
        manifest
            .reconcile_from_dir()
            .expect("one unreadable entry must not abort the reconcile");
        assert_eq!(
            manifest.segments,
            vec![screen_entry(0, "screen-0000.mov", 9)]
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn reconcile_and_write_complete_the_manifest_on_every_terminal() {
        // The exact manifest API the shell's event sink drives at a terminal —
        // for ALL THREE terminals, not just Finalized: reconcile from disk, map
        // the state, atomic write.
        for (state, wire) in [
            (SessionState::Finalized, "finalized"),
            (SessionState::Recovered, "recovered"),
            (SessionState::Failed, "failed"),
        ] {
            let folder = fresh_temp_dir(&format!("terminal-{wire}"));
            let mut manifest = test_manifest(folder.clone());
            std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 11]).expect("segment 0");
            std::fs::write(folder.join("screen-0001.mov"), vec![0u8; 22]).expect("final segment");
            manifest.reconcile_from_dir().expect("terminal reconcile");
            manifest.status = ManifestStatus::from_state(state);
            manifest.write().expect("terminal write");
            let raw =
                std::fs::read_to_string(folder.join("manifest.json")).expect("manifest on disk");
            let value: serde_json::Value = serde_json::from_str(&raw).expect("parseable manifest");
            assert_eq!(value["status"], wire, "terminal {wire} persists its status");
            let segments = value["segments"].as_array().expect("segments array");
            assert_eq!(segments.len(), 2, "terminal {wire} lists every segment");
            assert_eq!(segments[0]["file"], "screen-0000.mov");
            assert_eq!(segments[0]["bytes"], 11);
            assert_eq!(segments[1]["file"], "screen-0001.mov");
            assert_eq!(segments[1]["bytes"], 22);
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    // --- startup recovery of orphaned segments (Story 17.3) ----------------

    /// An `is_active` predicate reporting every folder inactive — the shape of
    /// a scan with no live recording session (the common case).
    fn recover_all(base: &Path, records: &dyn Fn(&Path) -> bool) -> Recovery {
        looked(records, |asked| {
            super::recover_orphaned_sessions(base, asked)
        })
    }

    /// The sessions that were finished; what the walks below are about.
    fn recover_orphaned_sessions(base: &Path, records: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        recover_all(base, records).finished
    }

    fn recover_orphaned_sessions_within(
        base: &Path,
        records: &dyn Fn(&Path) -> bool,
        visits: usize,
    ) -> Recovery {
        looked(records, |asked| {
            super::recover_orphaned_sessions_within(base, asked, visits)
        })
    }

    /// `look` where no session has a lock and none of them needs one.
    fn looked<T>(records: &dyn Fn(&Path) -> bool, look: impl FnOnce(Asked<'_>) -> T) -> T {
        look(Asked {
            locks: &Locks::within(PathBuf::from("/nonexistent")),
            records,
            outlives: false,
            device: None,
        })
    }

    fn finish_unfinished_session(folder: &Path, id: &str) -> Unfinished {
        looked(&no_folder_is_active, |asked| {
            super::finish_unfinished_session(folder, id, asked)
        })
    }

    /// The session as its own recorder leaves it.
    fn hold(folder: &Path) -> Result<HeldSession, Unfinished> {
        let id = SessionManifest::load(folder)
            .ok()
            .and_then(|manifest| manifest.session_id().map(str::to_owned));
        HeldSession::open(folder, id.as_deref(), &Writer::IsDone(None))
    }

    pub(super) fn no_folder_is_active(_folder: &std::path::Path) -> bool {
        false
    }

    /// Build a session folder holding a manifest at `status` plus
    /// `segment_count` dummy `screen-####.mov` files (each with a distinct,
    /// non-zero byte length so byte-identity is observable), and return the
    /// folder. The manifest's event-fed segment list deliberately misses the
    /// FINAL segment (which emits no `segmentClosed`) and carries a stale byte
    /// figure for the ones it has — exercising recovery's disk-authoritative
    /// rebuild (the final segment surfaces; sizes are repaired).
    fn stale_session(
        base: &std::path::Path,
        name: &str,
        status: ManifestStatus,
        segment_count: u32,
    ) -> std::path::PathBuf {
        let folder = base.join(name);
        std::fs::create_dir_all(&folder).expect("session folder");
        for index in 0..segment_count {
            // Distinct, non-zero lengths (10, 20, 30, …) so a stray remux or a
            // stale event-fed size is caught by the byte assertions.
            let bytes = vec![index as u8; ((index + 1) * 10) as usize];
            std::fs::write(folder.join(format!("screen-{index:04}.mov")), bytes)
                .expect("dummy segment");
        }
        let manifest = SessionManifest {
            version: MANIFEST_VERSION,
            session: name.to_owned(),
            status,
            capture_target: CaptureTarget::display(None),
            devices: test_devices(),
            // The event-fed view a crash freezes: every segment but the last
            // (no `segmentClosed` for the final one), each with a stale
            // 1-byte size a disk rebuild must repair.
            segments: (0..segment_count.saturating_sub(1))
                .map(|index| screen_entry(index, &format!("screen-{index:04}.mov"), 1))
                .collect(),
            meta: None,
            started_at: None,
            ended_at: None,
            microphone_silent_seconds: None,
            outside: None,
            folder: folder.clone(),
        };
        manifest.write().expect("write stale manifest");
        folder
    }

    #[test]
    fn load_round_trips_a_written_manifest_and_rebinds_the_folder() {
        let folder = fresh_temp_dir("load");
        let mut original = test_manifest(folder.clone());
        original.record_segment(screen_entry(0, "screen-0000.mov", 42));
        original.write().expect("write manifest");

        let loaded = SessionManifest::load(&folder).expect("load round-trip");
        assert_eq!(loaded.version, original.version);
        assert_eq!(loaded.session, original.session);
        assert_eq!(loaded.status, ManifestStatus::Recording);
        assert_eq!(loaded.capture_target, original.capture_target);
        assert_eq!(loaded.devices, original.devices);
        assert_eq!(loaded.segments, original.segments);
        // The runtime-only folder field is re-bound from the argument, not the
        // (never-persisted) serialized value.
        assert_eq!(loaded.folder(), folder.as_path());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn load_surfaces_a_secret_free_error_on_a_malformed_manifest() {
        let folder = fresh_temp_dir("load-bad");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("manifest.json"), b"{ not json").expect("bad manifest");
        let err = SessionManifest::load(&folder).expect_err("malformed manifest must error");
        match err {
            RecordingError::ManifestIo(message) => assert!(
                !message.contains(folder.to_string_lossy().as_ref()),
                "the error must not embed the folder path, got: {message}"
            ),
            other => panic!("expected ManifestIo, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn recover_marks_a_stale_recording_session_and_rebuilds_the_ledger() {
        let base = fresh_temp_dir("recover-base");
        // A stale `recording` session with three on-disk segments; the ledger
        // misses the final one (no `segmentClosed`) and carries stale sizes.
        let folder = stale_session(
            &base,
            "keeper-rec 2026-07-17 14.00.00",
            ManifestStatus::Recording,
            3,
        );

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(recovered, vec![folder.clone()]);

        // The manifest is now `recovered`, with the ledger rebuilt from disk:
        // the final/suppressed segment surfaced, real byte sizes, sorted by
        // (index, file).
        let reloaded = SessionManifest::load(&folder).expect("reload recovered manifest");
        assert_eq!(reloaded.status, ManifestStatus::Recovered);
        assert_eq!(
            reloaded.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 10),
                screen_entry(1, "screen-0001.mov", 20),
                screen_entry(2, "screen-0002.mov", 30),
            ]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- crash-orphaned `.partial` segments (Story 41.3) -------------------

    /// One top-level ISO-BMFF box: a 32-bit big-endian size, a 4CC type, then
    /// a zeroed payload — the framing every segment file uses.
    fn bmff_box(kind: &[u8; 4], payload: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload);
        out.extend_from_slice(&((8 + payload) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.resize(8 + payload, 0);
        out
    }

    /// What a fragmented segment holds once its first ~4 s fragment has
    /// flushed, in the box order an abandoned `AVAssetWriter` really produces:
    /// `ftyp wide mdat moov`, then the next fragment and the tail the crash
    /// dropped. The complete `moov` is the whole difference — with it every
    /// flushed fragment plays as-is, no remux.
    pub(super) fn flushed_segment_bytes() -> Vec<u8> {
        let mut out = bmff_box(b"ftyp", 12);
        out.extend(bmff_box(b"wide", 0));
        out.extend(bmff_box(b"mdat", 64));
        out.extend(bmff_box(b"moov", 48));
        out.extend(bmff_box(b"wide", 0));
        out.extend(unterminated_mdat(32));
        out
    }

    /// What a segment holds when the crash beat its first flush: `ftyp wide`
    /// and the growing, unterminated `mdat`. No `moov`, so there is not a
    /// frame any player can find — the file is worth nothing and is removed.
    fn unflushed_segment_bytes() -> Vec<u8> {
        let mut out = bmff_box(b"ftyp", 12);
        out.extend(bmff_box(b"wide", 0));
        out.extend(unterminated_mdat(100));
        out
    }

    /// The `mdat/0` a writer leaves mid-fragment: size zero means "to the end
    /// of the file", which is the one thing a crash cannot promise.
    fn unterminated_mdat(payload: usize) -> Vec<u8> {
        let mut out = 0u32.to_be_bytes().to_vec();
        out.extend_from_slice(b"mdat");
        out.resize(8 + payload, 0);
        out
    }

    #[test]
    fn recovery_finalises_a_usable_partial_and_the_ledger_carries_the_final_name() {
        let base = fresh_temp_dir("recover-partial-usable");
        let folder = stale_session(&base, "keeper-rec partial-ok", ManifestStatus::Recording, 2);
        // The segment the crash interrupted: one fragment flushed, so its
        // bytes are playable and the recording is genuinely on the drive.
        let usable = flushed_segment_bytes();
        std::fs::write(folder.join("screen-0002.mov.partial"), &usable).expect("partial");

        assert_eq!(
            recover_orphaned_sessions(&base, &no_folder_is_active),
            vec![folder.clone()]
        );

        assert!(
            !folder.join("screen-0002.mov.partial").exists(),
            "a recovered session must not still carry an in-progress name"
        );
        assert_eq!(
            std::fs::read(folder.join("screen-0002.mov")).expect("the finalised segment"),
            usable,
            "finalising is a rename — not one byte of the media may change"
        );
        let reloaded = SessionManifest::load(&folder).expect("reload recovered manifest");
        assert_eq!(reloaded.status, ManifestStatus::Recovered);
        assert_eq!(
            reloaded.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 10),
                screen_entry(1, "screen-0001.mov", 20),
                screen_entry(2, "screen-0002.mov", usable.len() as u64),
            ],
            "the salvaged segment enters the ledger under its FINAL name"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_discards_a_partial_with_no_usable_media() {
        let base = fresh_temp_dir("recover-partial-empty");
        let folder = stale_session(
            &base,
            "keeper-rec partial-empty",
            ManifestStatus::Recording,
            2,
        );
        std::fs::write(
            folder.join("screen-0002.mov.partial"),
            unflushed_segment_bytes(),
        )
        .expect("partial");

        assert_eq!(
            recover_orphaned_sessions(&base, &no_folder_is_active),
            vec![folder.clone()]
        );

        assert!(
            !folder.join("screen-0002.mov.partial").exists(),
            "an unusable partial is removed, not left as debris"
        );
        assert!(
            !folder.join("screen-0002.mov").exists(),
            "an unopenable file must never be published under a real segment name"
        );
        let reloaded = SessionManifest::load(&folder).expect("reload recovered manifest");
        assert_eq!(
            reloaded.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 10),
                screen_entry(1, "screen-0001.mov", 20),
            ],
            "the session keeps exactly what it really recorded"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A git-LFS pointer for `bytes` of media, in the exact three-line shape
    /// git-lfs writes (and the shape the field defect arrived in: 134 and 135
    /// bytes standing in for 799 MB and 1.9 GB).
    fn lfs_pointer(bytes: u64) -> Vec<u8> {
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {bytes}\n",
            "86ac462dcaf4a8b55e4e594b4707a83c360552cf88a4454227e0cc1433be6540"
        )
        .into_bytes()
    }

    #[test]
    fn a_pointer_segment_keeps_the_medias_real_size_in_the_ledger() {
        // The measured field case (DW-256): a session synced to a clone that
        // stores media as pointers. `metadata().len()` is ~130; the capture is
        // 837_784_110 bytes, and the pointer says so.
        let base = fresh_temp_dir("reconcile-pointer");
        let folder = base.join("keeper-rec pointer");
        std::fs::create_dir_all(&folder).expect("session folder");
        let pointer = lfs_pointer(837_784_110);
        std::fs::write(folder.join("screen-0000.mov"), &pointer).expect("pointer segment");
        std::fs::write(folder.join("screen-0001.mov"), vec![7u8; 42]).expect("real segment");
        let mut manifest = SessionManifest {
            version: MANIFEST_VERSION,
            session: "keeper-rec pointer".to_owned(),
            status: ManifestStatus::Finalized,
            capture_target: CaptureTarget::display(None),
            devices: test_devices(),
            segments: Vec::new(),
            meta: None,
            started_at: None,
            ended_at: None,
            microphone_silent_seconds: None,
            outside: None,
            folder: folder.clone(),
        };

        manifest.reconcile_from_dir().expect("reconcile");

        assert_eq!(
            manifest.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 837_784_110),
                screen_entry(1, "screen-0001.mov", 42),
            ],
            "a pointer contributes the media's size, real media its own"
        );
        assert!(
            pointer.len() < 200,
            "the stand-in really is the small file whose length must not be recorded"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_leaves_a_synced_session_whose_media_is_not_on_this_machine() {
        // The generator of the two conflict copies measured on 2026-09-17: a
        // still-`recording` folder arrives by sync on a pointer-only clone,
        // which salvaged it, wrote its own `recovered` manifest, committed it,
        // and diverged from the machine that was recording. The clone must do
        // nothing at all.
        let base = fresh_temp_dir("recover-synced-pointers");
        let folder = stale_session(&base, "keeper-rec synced", ManifestStatus::Recording, 2);
        std::fs::write(folder.join("screen-0000.mov"), lfs_pointer(837_784_110))
            .expect("pointer segment");
        std::fs::write(folder.join("screen-0001.mov"), lfs_pointer(2_007_949_579))
            .expect("pointer segment");
        // The other machine is mid-rotation, so its in-progress segment is
        // here as a pointer too. The probe finds no `moov` in a pointer, and
        // deleting it would destroy this clone's only reference to the media.
        std::fs::write(
            folder.join("screen-0002.mov.partial"),
            lfs_pointer(889_657_113),
        )
        .expect("partial pointer");
        let before = std::fs::read(folder.join("manifest.json")).expect("manifest before");

        assert_eq!(
            recover_orphaned_sessions(&base, &no_folder_is_active),
            Vec::<std::path::PathBuf>::new(),
            "a recording this machine does not hold is not this machine's to salvage"
        );

        assert!(
            folder.join("screen-0002.mov.partial").exists(),
            "a pointer must never be deleted as an unusable partial"
        );
        assert_eq!(
            std::fs::read(folder.join("manifest.json")).expect("manifest after"),
            before,
            "not one byte of the other machine's manifest may be rewritten"
        );
        let reloaded = SessionManifest::load(&folder).expect("reload");
        assert_eq!(
            reloaded.status,
            ManifestStatus::Recording,
            "the honest state is `recording`: this clone has not seen the end"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_crash_orphan_recorded_here_still_recovers_beside_an_unrelated_pointer() {
        // The guard must key on SEGMENT files only: a pointer that is not a
        // segment (an attachment, a sidecar) must not freeze the recovery of a
        // session that genuinely crashed on this machine.
        let base = fresh_temp_dir("recover-unrelated-pointer");
        let folder = stale_session(&base, "keeper-rec local", ManifestStatus::Recording, 2);
        std::fs::write(folder.join("attachment.pdf"), lfs_pointer(4_000_000)).expect("pointer");

        assert_eq!(
            recover_orphaned_sessions(&base, &no_folder_is_active),
            vec![folder.clone()],
            "an unrelated pointer is not evidence about where this was recorded"
        );
        assert_eq!(
            SessionManifest::load(&folder).expect("reload").status,
            ManifestStatus::Recovered
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The log line has to say WHICH of the two happened, and it is written
    /// from this report — so asserting the report is asserting the log without
    /// installing a subscriber.
    #[test]
    fn resolving_partials_reports_which_of_the_two_things_it_did() {
        let folder = fresh_temp_dir("resolve-partials");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(
            folder.join("screen-0003.mov.partial"),
            flushed_segment_bytes(),
        )
        .expect("usable partial");
        std::fs::write(
            folder.join("camera-0003.mov.partial"),
            unflushed_segment_bytes(),
        )
        .expect("unusable partial");

        let mut resolved = resolve_partial_segments(&folder).expect("listed");
        // `read_dir` order is not specified; the report's content is what
        // matters, not the order the filesystem happened to hand them over in.
        resolved.sort_by_key(|entry| entry.track);
        assert_eq!(
            resolved,
            vec![
                PartialSegmentRecovery {
                    track: "camera",
                    index: 3,
                    outcome: PartialSegmentOutcome::Discarded,
                },
                PartialSegmentRecovery {
                    track: "screen",
                    index: 3,
                    outcome: PartialSegmentOutcome::Finalized,
                },
            ]
        );
        assert!(folder.join("screen-0003.mov").is_file());
        assert!(!folder.join("camera-0003.mov").exists());
        assert!(!folder.join("camera-0003.mov.partial").exists());

        // Idempotent: nothing is left for a second pass to resolve.
        assert!(resolve_partial_segments(&folder)
            .expect("listed")
            .is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// One Ogg page: its header, one lacing value a packet of `body` takes, the body.
    fn ogg_page(granule: i64, body: usize) -> Vec<u8> {
        let mut page = b"OggS\0\0".to_vec();
        page.extend_from_slice(&granule.to_le_bytes());
        page.extend_from_slice(&[0; 12]);
        page.push(1);
        page.push(u8::try_from(body).expect("a small packet"));
        page.resize(page.len() + body, 7);
        page
    }

    /// An Ogg segment is worth keeping from its first whole page of sound on; the two
    /// header pages alone, or a page the crash cut, are nothing a player can open.
    #[test]
    fn a_crashed_ogg_segment_is_kept_from_its_first_sound_on() {
        let headers = [ogg_page(0, 19), ogg_page(0, 60)].concat();
        let sound = ogg_page(24_000, 200);
        let cut = &sound[..sound.len() - 1];
        for (what, bytes, outcome) in [
            (
                "a page of sound",
                [headers.clone(), sound.clone()].concat(),
                PartialSegmentOutcome::Finalized,
            ),
            (
                "sound, then a torn page",
                [headers.clone(), sound.clone(), cut.to_vec()].concat(),
                PartialSegmentOutcome::Finalized,
            ),
            (
                "headers alone",
                headers.clone(),
                PartialSegmentOutcome::Discarded,
            ),
            (
                "a torn first page of sound",
                [headers.clone(), cut.to_vec()].concat(),
                PartialSegmentOutcome::Discarded,
            ),
            ("only zeros", vec![0; 400], PartialSegmentOutcome::Kept),
            ("no Ogg at all", vec![7; 400], PartialSegmentOutcome::Open),
        ] {
            let folder = fresh_temp_dir("resolve-ogg");
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("audio-0002.ogg.partial"), &bytes).expect("partial");
            assert_eq!(
                resolve_partial_segments(&folder).expect("listed"),
                [PartialSegmentRecovery {
                    track: "audio",
                    index: 2,
                    outcome,
                }],
                "{what}"
            );
            assert_eq!(
                folder.join("audio-0002.ogg").is_file(),
                outcome == PartialSegmentOutcome::Finalized,
                "{what}"
            );
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    /// Removed is only what was read and holds nothing. One that does not read, or is no
    /// movie at all, keeps its name and its bytes.
    #[test]
    #[cfg(unix)]
    fn a_partial_that_cannot_be_made_out_is_never_removed() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = fresh_temp_dir("resolve-unread");
        std::fs::create_dir_all(&folder).expect("folder");
        let names =
            ["audio-0001", "audio-0002", "audio-0003"].map(|one| format!("{one}.m4a.partial"));
        std::fs::write(folder.join(&names[0]), vec![0u8; 4096]).expect("zeros");
        std::fs::write(folder.join(&names[1]), vec![7u8; 4096]).expect("no movie");
        std::fs::write(folder.join(&names[2]), flushed_segment_bytes()).expect("closed");
        let locked = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(folder.join(&names[2]), locked).expect("closed");
        // Root reads everything, and there is nothing to prove then.
        let root = std::fs::read(folder.join(&names[2])).is_ok();
        let mut outcomes = resolve_partial_segments(&folder).expect("listed");
        outcomes.sort_by_key(|one| one.index);
        let outcomes: Vec<_> = outcomes.iter().map(|one| one.outcome).collect();
        assert_eq!(
            outcomes[..2],
            [PartialSegmentOutcome::Kept, PartialSegmentOutcome::Open]
        );
        assert!(folder.join(&names[0]).is_file() && folder.join(&names[1]).is_file());
        if !root {
            assert_eq!(outcomes[2], PartialSegmentOutcome::Open);
            assert!(folder.join(&names[2]).is_file());
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A session that is over is left as it is, whatever lies beside it.
    #[test]
    fn a_session_that_is_over_is_not_opened_again() {
        let base = fresh_temp_dir("recover-marked");
        for status in [
            ManifestStatus::Finalized,
            ManifestStatus::Failed,
            ManifestStatus::Recovered,
        ] {
            let folder = stale_session(&base, &format!("marked {status:?}"), status, 1);
            let partial = folder.join("screen-0001.mov.partial");
            std::fs::write(&partial, flushed_segment_bytes()).expect("partial");
            let before = std::fs::read(folder.join("manifest.json")).expect("a manifest");
            assert_eq!(
                recover_all(&base, &no_folder_is_active),
                Recovery::default()
            );
            assert!(partial.is_file());
            let after = std::fs::read(folder.join("manifest.json")).expect("a manifest");
            assert_eq!(before, after);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    thread_local! {
        /// How many more [`cut_here`] are passed; `None` outside of the tests of them.
        static CUT_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
        /// Which of the next listings of a session's folder fails, which read of a segment
        /// and which question for its size: the first is 1, and 0 is none.
        static LISTINGS_FAIL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static READS_FAIL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static SIZES_FAIL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// What happens between the first question for a session and the claim on it.
        pub(super) static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn cut_here() {
        CUT_AFTER.with(|left| match left.get() {
            Some(0) => {
                left.set(None);
                panic!("keeper is killed here");
            }
            Some(more) => left.set(Some(more - 1)),
            None => {}
        });
    }

    fn fails_next(of: &std::cell::Cell<usize>) -> std::io::Result<()> {
        let Some(left) = of.get().checked_sub(1) else {
            return Ok(());
        };
        of.set(left);
        if left > 0 {
            return Ok(());
        }
        Err(std::io::Error::other("a passing fault"))
    }

    pub(super) fn a_size_may_fail() -> std::io::Result<()> {
        SIZES_FAIL.with(fails_next)
    }

    pub(super) fn between_check_and_claim() {
        if let Some(happens) = MEANWHILE.take() {
            happens();
        }
    }

    pub(super) fn a_listing_may_break_off() -> std::io::Result<()> {
        LISTINGS_FAIL.with(fails_next)
    }

    pub(super) fn a_read_may_fail() -> std::io::Result<()> {
        READS_FAIL.with(fails_next)
    }

    /// One pass of the recovery that is killed after `steps` of its steps. Whether it was
    /// killed: `false` once it came through.
    fn killed_after(base: &Path, steps: usize) -> bool {
        CUT_AFTER.with(|left| left.set(Some(steps)));
        let pass = std::panic::catch_unwind(|| {
            recover_orphaned_sessions(base, &no_folder_is_active);
        });
        CUT_AFTER.with(|left| left.set(None));
        pass.is_err()
    }

    /// Two segments nobody finished, one of them empty, beside one that is finished, in
    /// an unfinished session with an identity of its own.
    pub(super) fn a_session_with_partials(base: &Path) -> PathBuf {
        let folder = stale_session(base, "2026/interrupted", ManifestStatus::Recording, 1);
        let partial = |name: &str, bytes: Vec<u8>| {
            std::fs::write(folder.join(name), bytes).expect("partial");
        };
        partial("screen-0001.mov.partial", flushed_segment_bytes());
        partial("screen-0002.mov.partial", unflushed_segment_bytes());
        let mut manifest = SessionManifest::load(&folder).expect("manifest");
        manifest.meta = Some(SessionMeta {
            session_id: Some("device-session".to_owned()),
            ..SessionMeta::default()
        });
        manifest.write().expect("an identity");
        folder
    }

    /// The session is finished with all of its sound: each segment once in the ledger and
    /// in the archive, which has one row for it.
    fn assert_whole(base: &Path, folder: &Path, what: &str) {
        let manifest = SessionManifest::load(folder).expect("manifest");
        assert_eq!(manifest.status, ManifestStatus::Recovered, "{what}");
        let files: Vec<_> = manifest.segments.iter().map(|one| &one.file).collect();
        assert_eq!(files, ["screen-0000.mov", "screen-0001.mov"], "{what}");
        let sound = std::fs::read(folder.join("screen-0001.mov")).expect("its sound");
        assert_eq!(sound, flushed_segment_bytes(), "{what}");
        let conn = rusqlite::Connection::open_in_memory().expect("an archive");
        crate::archive_recordings::recordings::ensure_recordings_schema(&conn).expect("its tables");
        crate::archive_recordings::recordings_fts::ensure_recordings_fts(&conn).expect("its index");
        let request = crate::archive_recordings::RebuildRequest::new(base, "folder", None);
        crate::archive_recordings::recordings::rebuild_from_disk(&conn, &request).expect("rebuilt");
        let count = |table: &str| -> i64 {
            let count = format!("SELECT COUNT(*) FROM {table}");
            conn.query_row(&count, [], |row| row.get(0))
                .expect("a count")
        };
        assert_eq!(
            (count("recordings"), count("recording_segments")),
            (1, 2),
            "{what}"
        );
        assert!(
            crate::archive_recordings::recordings::holds_session(&conn, &manifest).expect("read")
        );
    }

    /// Keeper is killed after each single step of the repair, and after each of the next
    /// pass that finds what the first one left: the third pass always comes to the same.
    #[test]
    fn a_repair_that_is_killed_anywhere_is_finished_by_the_next_pass() {
        let quiet = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let mut first = 0;
        loop {
            let (mut second, mut cut) = (0, false);
            loop {
                let what = format!("killed after {first} and {second}");
                let base = fresh_temp_dir("recover-killed");
                let folder = a_session_with_partials(&base);
                cut |= killed_after(&base, first);
                let again = killed_after(&base, second);
                recover_orphaned_sessions(&base, &no_folder_is_active);
                assert_whole(&base, &folder, &what);
                let _ = std::fs::remove_dir_all(&base);
                if !again {
                    break;
                }
                second += 1;
            }
            if !cut {
                break;
            }
            first += 1;
        }
        std::panic::set_hook(quiet);
        assert!(first > 5, "only {first} steps were cut");
    }

    /// Whatever fails in one pass, a listing, a read, a rename or the manifest: the
    /// session stays unfinished, and says so, and the next pass finishes it whole.
    #[test]
    fn what_fails_in_one_pass_is_taken_up_by_the_next() {
        type Fault = fn(&Path);
        let faults: [(&str, Fault, Fault); 8] = [
            ("a first listing", |_| LISTINGS_FAIL.set(1), |_| ()),
            ("a second listing", |_| LISTINGS_FAIL.set(2), |_| ()),
            ("a first read", |_| READS_FAIL.set(1), |_| ()),
            ("a first size", |_| SIZES_FAIL.set(1), |_| ()),
            ("a second size", |_| SIZES_FAIL.set(2), |_| ()),
            (
                "something stands where the segment goes",
                |folder| std::fs::create_dir(folder.join("screen-0001.mov")).expect("in the way"),
                |folder| std::fs::remove_dir(folder.join("screen-0001.mov")).expect("away"),
            ),
            (
                "the manifest does not write",
                |folder| std::fs::create_dir(folder.join(".manifest.json.tmp")).expect("there"),
                |folder| std::fs::remove_dir(folder.join(".manifest.json.tmp")).expect("away"),
            ),
            ("nothing", |_| (), |_| ()),
        ];
        for (what, fault, over) in faults {
            let base = fresh_temp_dir("recover-hindered");
            let folder = a_session_with_partials(&base);
            fault(&folder);
            let first = recover_all(&base, &no_folder_is_active);
            if what != "nothing" {
                assert_eq!(first.hindered, std::slice::from_ref(&folder), "{what}");
                assert!(first.finished.is_empty(), "{what}");
                assert!(!session_is_over(&folder, "device-session"), "{what}");
                over(&folder);
                let one = finish_unfinished_session(&folder, "device-session");
                assert_eq!(one, Unfinished::Finished, "{what}");
            }
            assert_whole(&base, &folder, what);
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    /// What there is of a session can be played while a part of it is waited for.
    #[test]
    fn an_unfinished_session_lists_what_it_has() {
        let base = fresh_temp_dir("recover-partly");
        let folder = a_session_with_partials(&base);
        std::fs::write(folder.join("screen-0003.mov.partial"), [7; 64]).expect("no movie");
        let hindered = recover_all(&base, &no_folder_is_active).hindered;
        assert_eq!(hindered, std::slice::from_ref(&folder));
        let manifest = SessionManifest::load(&folder).expect("manifest");
        assert_eq!(manifest.status, ManifestStatus::Recording);
        assert_eq!(manifest.segments.len(), 2);
        assert!(folder.join("screen-0003.mov.partial").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A copy, or another container, of a segment that is there takes neither its place
    /// nor its row, and holds nothing up.
    #[test]
    fn a_partial_that_is_not_the_sessions_own_is_left() {
        let base = fresh_temp_dir("recover-copies");
        let folder = a_session_with_partials(&base);
        for finished in ["audio-0000.m4a", "screen-0000.mov"] {
            std::fs::write(folder.join(finished), flushed_segment_bytes()).expect("a segment");
        }
        let copies = [
            "screen-copy-0000.mov.partial",
            "screen-0.mov.partial",
            "screen-0000.mov.partial",
        ];
        for name in copies {
            std::fs::write(folder.join(name), flushed_segment_bytes()).expect("a copy");
        }
        let finished = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(finished, std::slice::from_ref(&folder));
        let manifest = SessionManifest::load(&folder).expect("manifest");
        let files: Vec<_> = manifest.segments.iter().map(|one| &one.file).collect();
        assert_eq!(
            files,
            ["audio-0000.m4a", "screen-0000.mov", "screen-0001.mov"]
        );
        for name in copies {
            assert!(folder.join(name).is_file(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// What a file named as a segment may hold.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Holds {
        None,
        /// It plays to its end.
        Good,
        /// Its beginning, and nothing that plays.
        CutOff,
        Zeros,
        Empty,
        /// Something nobody can make out.
        Unreadable,
    }

    impl Holds {
        fn bytes(self, name: &str) -> Vec<u8> {
            let is_ogg = name.contains(".ogg");
            match self {
                Self::Good if is_ogg => {
                    [ogg_page(0, 19), ogg_page(0, 60), ogg_page(24_000, 200)].concat()
                }
                Self::Good => flushed_segment_bytes(),
                Self::CutOff if is_ogg => [ogg_page(0, 19), ogg_page(0, 60)].concat(),
                Self::CutOff => unflushed_segment_bytes(),
                Self::Zeros => vec![0; 400],
                Self::Empty | Self::None => Vec::new(),
                Self::Unreadable => vec![7; 400],
            }
        }
    }

    /// The folder of an unfinished session that holds `files`, looked at once. `label` is the
    /// test's own: two that share one meet in one folder ([`fresh_temp_dir`]).
    fn looked_at(label: &str, files: &[(&str, Holds)]) -> (PathBuf, PathBuf, Recovery) {
        let base = fresh_temp_dir(label);
        let folder = stale_session(&base, "2026/one", ManifestStatus::Recording, 0);
        let mut manifest = SessionManifest::load(&folder).expect("manifest");
        manifest.meta = Some(SessionMeta {
            session_id: Some("device-session".to_owned()),
            ..SessionMeta::default()
        });
        manifest.write().expect("an identity");
        for (name, holds) in files {
            if *holds != Holds::None {
                std::fs::write(folder.join(name), holds.bytes(name)).expect("a file");
            }
        }
        let recovery = recover_all(&base, &no_folder_is_active);
        (base, folder, recovery)
    }

    /// After a look the folder holds exactly `files`, its ledger and the archive exactly
    /// `ledger`, and the session is open or not; and a second look changes nothing.
    fn assert_came_to(
        looked: (PathBuf, PathBuf, Recovery),
        files: &[(&str, Holds)],
        ledger: &[&str],
        is_open: bool,
        what: &str,
    ) {
        let (base, folder, recovery) = looked;
        assert_eq!(recovery.hindered.len(), usize::from(is_open), "{what}");
        assert_eq!(recovery.finished.len(), usize::from(!is_open), "{what}");
        for look in 0..2 {
            let what = format!("{what}, look {look}");
            let mut there: Vec<_> = std::fs::read_dir(&folder)
                .expect("folder")
                .flatten()
                .map(|one| one.file_name().to_string_lossy().into_owned())
                .filter(|name| name != "manifest.json")
                .collect();
            there.sort();
            let mut expected: Vec<_> = files.iter().map(|(name, _)| (*name).to_owned()).collect();
            expected.sort();
            assert_eq!(there, expected, "{what}");
            for (name, holds) in files {
                let bytes = std::fs::read(folder.join(name)).expect("a file");
                assert_eq!(bytes, holds.bytes(name), "{what}: {name}");
            }
            let manifest = SessionManifest::load(&folder).expect("manifest");
            assert_eq!(
                manifest.status == ManifestStatus::Recording,
                is_open,
                "{what}"
            );
            let listed: Vec<_> = manifest.segments.iter().map(|one| &one.file).collect();
            assert_eq!(listed, ledger, "{what}");
            let conn = rusqlite::Connection::open_in_memory().expect("an archive");
            crate::archive_recordings::ensure_recordings_tables(&conn).expect("its tables");
            let request = crate::archive_recordings::RebuildRequest::new(&base, "folder", None);
            crate::archive_recordings::recordings::rebuild_from_disk(&conn, &request)
                .expect("rebuilt");
            let rows: usize = conn
                .query_row("SELECT COUNT(*) FROM recording_segments", [], |row| {
                    row.get(0)
                })
                .expect("a count");
            assert_eq!(rows, ledger.len(), "{what}");
            recover_all(&base, &no_folder_is_active);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Every pair of a finished file and one in progress, under one name, under the name of
    /// a copy and with the other ending. A copy counts as if it were not there.
    #[test]
    fn a_finished_file_and_one_in_progress_come_to_one_segment() {
        use Holds::{CutOff, Empty, Good, None, Unreadable, Zeros};
        const PARTIAL: &str = "audio-0000.ogg.partial";
        const TAKEN: &str = "audio-0000.ogg";
        for (name, is_segment) in [
            (TAKEN, true),
            ("audio-0000.m4a", true),
            ("audio-copy-0000.ogg", false),
            ("audio-0.ogg", false),
        ] {
            for finished in [None, Good, Empty, Unreadable] {
                for partial in [None, Good, CutOff, Zeros, Unreadable] {
                    let what = format!("{finished:?} {name} beside {partial:?}");
                    let is_one = is_segment && finished != None;
                    // What becomes of the partial: it stays, takes its name, or goes.
                    let (stays, published, is_open) = match (is_one, finished, partial) {
                        (_, _, None) => (false, false, false),
                        // It would take the very name of the one that plays.
                        (true, Good, _) if name == TAKEN => (true, false, false),
                        (true, _, Good) => (true, false, true),
                        (_, _, Good) => (false, true, false),
                        (_, _, CutOff) => (false, false, false),
                        (_, _, Zeros) => (true, false, false),
                        (_, _, Unreadable) => (true, false, true),
                        (_, _, Empty) => unreachable!("no such partial"),
                    };
                    let mut files = Vec::new();
                    let mut ledger = Vec::new();
                    if finished != None {
                        files.push((name, finished));
                    }
                    if is_one {
                        ledger.push(name);
                    }
                    if stays {
                        files.push((PARTIAL, partial));
                    }
                    if published {
                        files.push((TAKEN, partial));
                        ledger.push(TAKEN);
                    }
                    let looked =
                        looked_at("table-finished", &[(name, finished), (PARTIAL, partial)]);
                    assert_came_to(looked, &files, &ledger, is_open, &what);
                }
            }
        }
    }

    /// Two files in progress for one segment, of different kinds: one of them is it, or
    /// none until that is certain; never both.
    #[test]
    fn two_files_in_progress_come_to_one_segment() {
        use Holds::{CutOff, Good, Unreadable, Zeros};
        let names = ["audio-0000.m4a", "audio-0000.ogg"];
        let partials = ["audio-0000.m4a.partial", "audio-0000.ogg.partial"];
        for first in [Good, CutOff, Zeros, Unreadable] {
            for second in [Good, CutOff, Zeros, Unreadable] {
                let both = [first, second];
                let plays = both.iter().filter(|one| **one == Good).count();
                let unknown = both.contains(&Unreadable);
                let conflict = plays == 2 || (plays == 1 && unknown);
                let (mut files, mut ledger) = (Vec::new(), Vec::new());
                for at in 0..2 {
                    match both[at] {
                        Good if !conflict => {
                            files.push((names[at], Good));
                            ledger.push(names[at]);
                        }
                        CutOff if !conflict => {}
                        holds => files.push((partials[at], holds)),
                    }
                }
                let looked = looked_at(
                    "table-partials",
                    &[(partials[0], first), (partials[1], second)],
                );
                let what = format!("{both:?}");
                assert_came_to(looked, &files, &ledger, conflict || unknown, &what);
            }
        }
    }

    /// Two finished files of one segment, of different kinds, as no recorder leaves them: one
    /// entry, of the one that plays; and where both do the session is not closed.
    #[test]
    fn two_finished_files_of_one_segment_are_one_entry_or_a_question() {
        use Holds::{Empty, Good, Unreadable};
        let names = ["audio-0000.m4a", "audio-0000.ogg"];
        for first in [Good, Empty, Unreadable] {
            for second in [Good, Empty, Unreadable] {
                let files = [(names[0], first), (names[1], second)];
                let entry = names[usize::from(first != Good && second == Good)];
                let is_open = first == Good && second == Good;
                let what = format!("{first:?} and {second:?}");
                assert_came_to(
                    looked_at("table-kinds", &files),
                    &files,
                    &[entry],
                    is_open,
                    &what,
                );
            }
        }
    }

    /// Main's own pass: each file in progress by itself, against its own name only.
    fn as_main_did(folder: &Path) {
        for entry in std::fs::read_dir(folder).expect("folder").flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(finished) = name.strip_suffix(PARTIAL_SEGMENT_SUFFIX) else {
                continue;
            };
            let target = folder.join(finished);
            if target.exists() {
                continue;
            }
            let plays = probe_partial_segment(&target, &path).expect("read") == Probed::Plays;
            if plays {
                std::fs::rename(&path, &target).expect("renamed");
            } else {
                std::fs::remove_file(&path).expect("removed");
            }
        }
    }

    /// Where main was right it is right still: the same files, the same ledger; and a
    /// session that main has closed is not touched.
    #[test]
    fn where_main_was_right_it_comes_to_the_same() {
        use Holds::{CutOff, Good};
        for files in [
            vec![("audio-0000.ogg.partial", Good)],
            vec![("audio-0000.ogg.partial", CutOff)],
            vec![("audio-0000.ogg", Good), ("audio-0001.ogg.partial", Good)],
            vec![("screen-0000.mov", Good), ("camera-0000.mov.partial", Good)],
            vec![
                ("audio-copy-0000.ogg", Good),
                ("audio-0000.ogg.partial", Good),
            ],
        ] {
            let (ours, folder, _) = looked_at("table-main", &files);
            let (theirs, mains, _) = looked_at("table-main", &[]);
            for (name, holds) in &files {
                std::fs::write(mains.join(name), holds.bytes(name)).expect("a file");
            }
            as_main_did(&mains);
            let names = |folder: &Path| {
                let mut all = names_in(folder).expect("listed");
                all.sort();
                all
            };
            assert_eq!(names(&folder), names(&mains), "{files:?}");
            let before = std::fs::read(mains.join("manifest.json")).expect("a manifest");
            assert_eq!(
                recover_all(&theirs, &no_folder_is_active),
                Recovery::default()
            );
            let after = std::fs::read(mains.join("manifest.json")).expect("a manifest");
            assert_eq!(before, after, "it is over");
            let _ = std::fs::remove_dir_all(&ours);
            let _ = std::fs::remove_dir_all(&theirs);
        }
    }

    /// The ordinary end of a session: whatever fails once at it, a listing or the size of a
    /// segment, wherever it does, closes nothing and loses nothing; what the recorder said
    /// of its segments is there after the next look.
    #[test]
    fn an_ordinary_end_closes_only_what_it_saw_whole() {
        type Fault = fn();
        let faults: [(&str, Fault); 5] = [
            ("the first listing", || LISTINGS_FAIL.set(1)),
            ("the second listing", || LISTINGS_FAIL.set(2)),
            ("the first size", || SIZES_FAIL.set(1)),
            ("the last size", || SIZES_FAIL.set(3)),
            ("nothing", || ()),
        ];
        for (what, fault) in faults {
            let base = fresh_temp_dir("close-hindered");
            let folder = stale_session(&base, "2026/one", ManifestStatus::Recording, 3);
            let mut heard = SessionManifest::load(&folder).expect("manifest");
            for index in 0..3_u32 {
                let bounds = Some(f64::from(index));
                heard.record_segment(SegmentEntry {
                    pts_start: bounds,
                    ..screen_entry(index, &format!("screen-{index:04}.mov"), 1)
                });
            }
            fault();
            let ended = Some("2026-12-26T10:00:00Z".to_owned());
            let closed = hold(&folder)
                .is_ok_and(|mut held| held.close(&heard, ManifestStatus::Finalized, ended));
            assert_eq!(closed, what == "nothing", "{what}");
            let there = SessionManifest::load(&folder).expect("manifest");
            assert_eq!(there.status == ManifestStatus::Finalized, closed, "{what}");
            if !closed {
                recover_all(&base, &no_folder_is_active);
            }
            let whole = SessionManifest::load(&folder).expect("manifest");
            assert_ne!(whole.status, ManifestStatus::Recording, "{what}");
            let files: Vec<_> = whole.segments.iter().map(|one| one.index).collect();
            assert_eq!(files, [0, 1, 2], "{what}");
            let bounds: Vec<_> = whole.segments.iter().map(|one| one.pts_start).collect();
            assert_eq!(bounds, [Some(0.0), Some(1.0), Some(2.0)], "{what}");
            assert!(whole.ended_at.is_some(), "{what}");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    /// An entry goes from the ledger only with its file.
    #[test]
    fn a_known_segment_stays_until_its_file_is_gone() {
        let base = fresh_temp_dir("ledger-known");
        let folder = stale_session(&base, "2026/one", ManifestStatus::Recording, 3);
        let mut manifest = SessionManifest::load(&folder).expect("manifest");
        assert!(manifest.reconcile_from_dir().expect("read"));
        let all = manifest.segments.clone();
        SIZES_FAIL.set(2);
        assert!(!manifest.reconcile_from_dir().expect("listed"));
        assert_eq!(manifest.segments, all);
        LISTINGS_FAIL.set(1);
        assert!(manifest.reconcile_from_dir().is_err());
        assert_eq!(manifest.segments, all);
        std::fs::remove_file(folder.join("screen-0001.mov")).expect("removed");
        assert!(manifest.reconcile_from_dir().expect("read"));
        assert_eq!(manifest.segments.len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// An id comes from a manifest, and that from anywhere: it names a file only where it
    /// is a plain name.
    #[test]
    fn an_id_that_is_a_path_names_no_file() {
        let locks = Locks::within(PathBuf::from("locks"));
        assert_eq!(
            locks.of("01KY-01KZ"),
            Some(PathBuf::from("locks/01KY-01KZ.lock"))
        );
        for id in ["", "../one", "a/b", "a.b", "..", "a\\b"] {
            assert_eq!(locks.of(id), None, "{id}");
        }
    }

    /// Taken back while another session lies there: that one stays whole.
    #[test]
    fn taking_back_is_for_the_session_that_was_meant() {
        let base = fresh_temp_dir("take-back");
        let folder = a_session_with_partials(&base);
        let held = HeldSession::open(&folder, Some("another"), &Writer::IsDone(None));
        assert_eq!(held.err(), Some(Unfinished::Missing));
        let held = hold(&folder).expect("free");
        assert!(!held.take_back(&[]), "it holds segments");
        assert!(folder.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A folder that is gone, or that holds another session by now, is told as that: not
    /// as finished, and nothing in it is touched.
    #[test]
    fn a_remembered_folder_may_be_gone_or_anothers() {
        let base = fresh_temp_dir("recover-elsewhere");
        let folder = a_session_with_partials(&base);
        let look = |folder: &Path, id: &str| finish_unfinished_session(folder, id);
        assert_eq!(look(&folder, "another"), Unfinished::Missing);
        assert!(!session_is_over(&folder, "device-session"));
        assert_eq!(
            look(&base.join("away"), "device-session"),
            Unfinished::Missing
        );
        assert_eq!(look(&folder, "device-session"), Unfinished::Finished);
        assert_eq!(look(&folder, "device-session"), Unfinished::Over);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Two that come to one folder at a time: the later one leaves it.
    #[test]
    fn a_folder_that_is_repaired_is_left_to_whoever_does_it() {
        let base = fresh_temp_dir("recover-twice");
        let folder = a_session_with_partials(&base);
        let held = hold(&folder).expect("free");
        assert_eq!(
            finish_unfinished_session(&folder, "device-session"),
            Unfinished::Live
        );
        drop(held);
        let mut held = hold(&folder).expect("free again");
        assert_eq!(held.finish(), Unfinished::Finished);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Only files the ledger would have claimed are the recovery pass's to
    /// rename or delete. A user's own `.partial` in a session folder is
    /// already excluded from sync, which is a nuisance; having it silently
    /// deleted would be a betrayal.
    #[test]
    fn resolving_partials_never_touches_a_file_that_is_not_a_segment() {
        let folder = fresh_temp_dir("resolve-partials-foreign");
        std::fs::create_dir_all(&folder).expect("folder");
        for name in [
            "notes.txt.partial",
            "x.partial",
            "screen-holiday.mov.partial",
        ] {
            std::fs::write(folder.join(name), b"the user's own bytes").expect("foreign file");
        }

        assert!(resolve_partial_segments(&folder)
            .expect("listed")
            .is_empty());
        for name in [
            "notes.txt.partial",
            "x.partial",
            "screen-holiday.mov.partial",
        ] {
            assert_eq!(
                std::fs::read(folder.join(name)).expect("still there"),
                b"the user's own bytes",
                "{name} is not ours to resolve"
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The one irreversible call in this module, guarded on its own account:
    /// a `.partial` that is a git-LFS pointer names media held on another
    /// machine, and the `moov` probe can only ever conclude "unusable" about
    /// a pointer — so the discard arm would delete the sole reference to a
    /// segment that is perfectly intact somewhere else (DW-256).
    #[test]
    fn resolving_partials_never_deletes_a_pointer() {
        let folder = fresh_temp_dir("resolve-partials-pointer");
        std::fs::create_dir_all(&folder).expect("folder");
        let pointer = lfs_pointer(889_657_113);
        std::fs::write(folder.join("camera-0003.mov.partial"), &pointer).expect("partial pointer");

        let resolved = resolve_partial_segments(&folder).expect("listed");
        assert_eq!(
            resolved.iter().map(|one| one.outcome).collect::<Vec<_>>(),
            [PartialSegmentOutcome::Open],
            "neither finalised nor discarded: this machine cannot judge it"
        );
        assert_eq!(
            std::fs::read(folder.join("camera-0003.mov.partial")).expect("still there"),
            pointer,
            "the stand-in for another machine's segment stays, byte for byte"
        );
        assert!(
            !folder.join("camera-0003.mov").exists(),
            "and it is never published under a finished name either"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The last line of defence: even if a `.partial` survives every step
    /// above, the rebuild must not write its name into the ledger. A
    /// half-written file committed once is a corrupt file forever.
    #[test]
    fn the_rebuilt_ledger_never_carries_a_partial_name() {
        let folder = fresh_temp_dir("reconcile-partial");
        let mut manifest = test_manifest(folder.clone());
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 12]).expect("segment");
        std::fs::write(folder.join("screen-0001.mov.partial"), vec![0u8; 999]).expect("partial");

        manifest.reconcile_from_dir().expect("reconcile");

        assert_eq!(
            manifest.segments,
            vec![screen_entry(0, "screen-0000.mov", 12)],
            "only the finished segment is a ledger entry"
        );
        assert!(
            folder.join("screen-0001.mov.partial").is_file(),
            "the rebuild reads the folder; it never deletes from it"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The live readouts are the one place the in-progress name is the point:
    /// the file being measured is precisely the one being written.
    #[test]
    fn the_size_readouts_count_the_segment_being_written() {
        let folder = fresh_temp_dir("partial-size");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 100]).expect("closed segment");
        std::fs::write(folder.join("screen-0001.mov.partial"), vec![0u8; 40])
            .expect("open segment");

        assert_eq!(
            session_bytes_on_disk(&folder),
            140,
            "a total that ignored the open segment would step at each rotation \
             instead of climbing"
        );
        assert_eq!(
            current_segment_bytes_on_disk(&folder),
            40,
            "the segment meter measures the open segment, which is the partial one"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn recover_handles_a_session_that_crashed_before_the_first_segment() {
        let base = fresh_temp_dir("recover-empty");
        let folder = stale_session(
            &base,
            "keeper-rec no-segments",
            ManifestStatus::Recording,
            0,
        );

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(recovered, vec![folder.clone()]);
        let reloaded = SessionManifest::load(&folder).expect("reload");
        assert_eq!(reloaded.status, ManifestStatus::Recovered);
        assert!(
            reloaded.segments.is_empty(),
            "no segments on disk ⇒ an honest empty ledger"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_never_remuxes_segment_files_are_byte_identical() {
        let base = fresh_temp_dir("recover-noremux");
        let folder = stale_session(&base, "keeper-rec noremux", ManifestStatus::Recording, 3);
        // Capture every segment file's bytes before recovery.
        let before: Vec<(std::path::PathBuf, Vec<u8>)> = (0..3)
            .map(|index| {
                let path = folder.join(format!("screen-{index:04}.mov"));
                let bytes = std::fs::read(&path).expect("read segment before");
                (path, bytes)
            })
            .collect();

        recover_orphaned_sessions(&base, &no_folder_is_active);

        // Every segment file is byte-for-byte unchanged — only `manifest.json`
        // may have been rewritten.
        for (path, expected) in &before {
            let after = std::fs::read(path).expect("read segment after");
            assert_eq!(
                &after, expected,
                "segment {path:?} must be byte-identical after recovery (no remux)"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_leaves_terminal_sessions_byte_untouched_and_idempotent() {
        for status in [
            ManifestStatus::Finalized,
            ManifestStatus::Recovered,
            ManifestStatus::Failed,
        ] {
            let base = fresh_temp_dir(&format!("recover-terminal-{status:?}"));
            let folder = stale_session(&base, "keeper-rec terminal", status, 2);
            let before =
                std::fs::read(folder.join("manifest.json")).expect("manifest bytes before");

            let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
            assert!(
                recovered.is_empty(),
                "a {status:?} session must not be recovered"
            );
            // The terminal manifest is left byte-for-byte as-is: no status
            // flip, no reconcile, no rewrite.
            let after = std::fs::read(folder.join("manifest.json")).expect("manifest bytes after");
            assert_eq!(
                after, before,
                "a {status:?} manifest must be byte-untouched"
            );
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn recover_returns_empty_for_a_missing_base_dir() {
        let base = fresh_temp_dir("recover-missing");
        // `base` is a fresh path that does not exist.
        assert!(!base.exists());
        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert!(recovered.is_empty(), "a missing base dir is a silent no-op");
    }

    #[cfg(unix)]
    #[test]
    fn recover_returns_empty_for_an_unreadable_base_dir() {
        use std::os::unix::fs::PermissionsExt;
        let base = fresh_temp_dir("recover-unreadable-base");
        stale_session(&base, "keeper-rec hidden", ManifestStatus::Recording, 1);
        // Revoke every permission on the base so `read_dir` itself fails.
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o000))
            .expect("chmod base 000");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert!(
            recovered.is_empty(),
            "an unreadable base dir must warn and yield an empty list"
        );

        // Restore so cleanup (and the leftover-dir sweep) can remove the tree.
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755))
            .expect("chmod base 755");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_skips_a_malformed_manifest_without_aborting_a_sibling() {
        let base = fresh_temp_dir("recover-malformed");
        // A folder with a malformed manifest, and a sibling valid stale session.
        let bad = base.join("keeper-rec broken");
        std::fs::create_dir_all(&bad).expect("bad folder");
        std::fs::write(bad.join("manifest.json"), b"{ not json at all").expect("bad manifest");
        let good = stale_session(&base, "keeper-rec good", ManifestStatus::Recording, 2);

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![good.clone()],
            "the malformed sibling must be skipped"
        );
        // The good session was recovered; the corrupt manifest is untouched.
        assert_eq!(
            SessionManifest::load(&good).expect("reload good").status,
            ManifestStatus::Recovered
        );
        assert_eq!(
            std::fs::read(bad.join("manifest.json")).expect("corrupt manifest bytes"),
            b"{ not json at all",
            "a corrupt manifest must be left byte-untouched"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_skips_stray_non_session_entries() {
        let base = fresh_temp_dir("recover-strays");
        std::fs::create_dir_all(&base).expect("base");
        // A loose file (not a directory).
        std::fs::write(base.join("loose.txt"), b"stray").expect("loose file");
        // A subdirectory without a manifest.
        std::fs::create_dir(base.join("no-manifest")).expect("empty subdir");
        // A valid stale session that must still be recovered.
        let good = stale_session(&base, "keeper-rec real", ManifestStatus::Recording, 1);

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(recovered, vec![good], "only the real session is recovered");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_skips_a_newer_schema_version() {
        let base = fresh_temp_dir("recover-newer");
        let folder = base.join("keeper-rec future");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("screen-0000.mov"), vec![0u8; 10]).expect("segment");
        // A `recording` manifest whose schema version is newer than we understand.
        let manifest = SessionManifest {
            version: MANIFEST_VERSION + 1,
            session: "keeper-rec future".to_owned(),
            status: ManifestStatus::Recording,
            capture_target: CaptureTarget::display(None),
            devices: test_devices(),
            segments: Vec::new(),
            meta: None,
            started_at: None,
            ended_at: None,
            microphone_silent_seconds: None,
            outside: None,
            folder: folder.clone(),
        };
        manifest.write().expect("write newer manifest");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert!(
            recovered.is_empty(),
            "a newer-schema manifest must never be rewritten"
        );
        // Its status is left untouched.
        let reloaded = SessionManifest::load(&folder).expect("reload");
        assert_eq!(reloaded.status, ManifestStatus::Recording);
        assert_eq!(reloaded.version, MANIFEST_VERSION + 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_is_idempotent_a_second_run_is_a_no_op() {
        let base = fresh_temp_dir("recover-idempotent");
        stale_session(&base, "keeper-rec once", ManifestStatus::Recording, 2);

        let first = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(first.len(), 1, "the first run recovers the stale session");
        let second = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert!(
            second.is_empty(),
            "the second run finds no `recording` manifest — a no-op"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_salvages_multiple_orphans_in_deterministic_folder_order() {
        let base = fresh_temp_dir("recover-order");
        // Create sessions out of lexicographic order; recovery must salvage
        // every one and return them folder-sorted regardless of `read_dir`
        // order.
        let noon = stale_session(
            &base,
            "keeper-rec 2026-07-17 12.00.00",
            ManifestStatus::Recording,
            1,
        );
        let morning = stale_session(
            &base,
            "keeper-rec 2026-07-17 09.00.00",
            ManifestStatus::Recording,
            1,
        );
        let evening = stale_session(
            &base,
            "keeper-rec 2026-07-17 15.00.00",
            ManifestStatus::Recording,
            1,
        );

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(recovered, vec![morning, noon, evening]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn recover_isolates_a_per_folder_write_failure() {
        use std::os::unix::fs::PermissionsExt;
        let base = fresh_temp_dir("recover-write-fail");
        // Two stale sessions; `wedged`'s folder is read-only so recovery's
        // atomic `write` (which creates `.manifest.json.tmp` inside it) fails.
        let wedged = stale_session(&base, "keeper-rec a-wedged", ManifestStatus::Recording, 1);
        let good = stale_session(&base, "keeper-rec b-good", ManifestStatus::Recording, 1);
        std::fs::set_permissions(&wedged, std::fs::Permissions::from_mode(0o555))
            .expect("chmod wedged 555");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![good.clone()],
            "the wedged folder's write failure must not stop its sibling"
        );
        assert_eq!(
            SessionManifest::load(&good).expect("reload good").status,
            ManifestStatus::Recovered
        );
        // The wedged folder's manifest still reads `recording` (the write
        // never landed) — the next pass will retry it.
        assert_eq!(
            SessionManifest::load(&wedged)
                .expect("reload wedged")
                .status,
            ManifestStatus::Recording
        );

        std::fs::set_permissions(&wedged, std::fs::Permissions::from_mode(0o755))
            .expect("chmod wedged 755");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_leaves_a_reserved_live_folder_byte_untouched_and_unreturned() {
        let base = fresh_temp_dir("recover-live-guard");
        // Two `recording` sessions: `live` stands in for a session the shell
        // has reserved (live, mid-start, or still landing its terminal write);
        // `orphan` is a genuine prior crash.
        let live = stale_session(&base, "keeper-rec live", ManifestStatus::Recording, 2);
        let orphan = stale_session(&base, "keeper-rec orphan", ManifestStatus::Recording, 1);
        let live_before = std::fs::read(live.join("manifest.json")).expect("live bytes before");

        let live_guard = live.clone();
        let is_active = move |folder: &std::path::Path| folder == live_guard;
        let recovered = recover_orphaned_sessions(&base, &is_active);

        // Only the orphan is recovered; the reserved live folder is never
        // reconciled, never rewritten, never returned.
        assert_eq!(
            recovered,
            vec![orphan],
            "the reserved live folder must not be recovered"
        );
        let live_after = std::fs::read(live.join("manifest.json")).expect("live bytes after");
        assert_eq!(
            live_after, live_before,
            "the reserved live folder's manifest must be byte-for-byte untouched"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn recover_skips_a_symlinked_base_dir_entry() {
        let base = fresh_temp_dir("recover-symlink");
        std::fs::create_dir_all(&base).expect("base");
        // A real stale `recording` session living OUTSIDE the base dir,
        // reachable only through a symlink inside it.
        let outside = fresh_temp_dir("recover-symlink-target");
        std::fs::create_dir_all(&outside).expect("outside base");
        let target = stale_session(&outside, "keeper-rec outside", ManifestStatus::Recording, 1);
        std::os::unix::fs::symlink(&target, base.join("keeper-rec linked"))
            .expect("symlink into base");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert!(
            recovered.is_empty(),
            "a symlinked entry must be skipped, never followed"
        );
        // The out-of-tree session was never touched.
        assert_eq!(
            SessionManifest::load(&target)
                .expect("reload target")
                .status,
            ManifestStatus::Recording,
            "recovery must never rewrite a manifest outside the destination tree"
        );
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn recover_finds_a_session_nested_under_the_templates_year_folder() {
        let base = fresh_temp_dir("recover-nested");
        // What the default template (`{yyyy}/{yyyy}-{mm}-{dd} {HH}{MM}`) writes:
        // the session is a GRANDCHILD of the destination root, not a child.
        let folder = stale_session(&base, "2026/2026-08-06 1536", ManifestStatus::Recording, 3);

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![folder.clone()],
            "a nested session must be recovered exactly like a flat one"
        );
        let reloaded = SessionManifest::load(&folder).expect("reload recovered manifest");
        assert_eq!(reloaded.status, ManifestStatus::Recovered);
        assert_eq!(
            reloaded.segments,
            vec![
                screen_entry(0, "screen-0000.mov", 10),
                screen_entry(1, "screen-0001.mov", 20),
                screen_entry(2, "screen-0002.mov", 30),
            ],
            "nesting changes where the walk looks, not what it salvages"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_stops_at_the_depth_cap_without_erroring() {
        let base = fresh_temp_dir("recover-deep");
        // Ten components below the root — past the eight-component cap.
        let deep = stale_session(
            &base,
            "a/b/c/d/e/f/g/h/i/deep",
            ManifestStatus::Recording,
            1,
        );
        // A session inside the cap, in the same tree, proves the walk kept
        // going rather than bailing out at the deep branch.
        let shallow = stale_session(&base, "a/b/shallow", ManifestStatus::Recording, 1);

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![shallow],
            "nothing past the depth cap is reported, and the walk does not error"
        );
        assert_eq!(
            SessionManifest::load(&deep).expect("reload deep").status,
            ManifestStatus::Recording,
            "a folder past the cap is never even read for rewriting"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_never_descends_into_a_session_folder() {
        let base = fresh_temp_dir("recover-no-descend");
        let folder = stale_session(&base, "2026/keeper-rec real", ManifestStatus::Recording, 1);
        // A decoy session tucked INSIDE the real one. A session folder holds
        // segments, not more sessions; walking into one would surface a second
        // card for the same recording.
        let decoy = folder.join("nested");
        std::fs::create_dir_all(&decoy).expect("decoy folder");
        std::fs::write(
            decoy.join("manifest.json"),
            std::fs::read(folder.join("manifest.json")).expect("copy the real manifest"),
        )
        .expect("decoy manifest");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![folder],
            "exactly one session is recovered — the decoy inside it is never walked to"
        );
        let reloaded = SessionManifest::load(&decoy).expect("reload decoy");
        assert_eq!(
            reloaded.status,
            ManifestStatus::Recording,
            "the decoy manifest must be left untouched"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_skips_dot_directories() {
        let base = fresh_temp_dir("recover-dotdir");
        // A session the user deleted: the OS moved it under `.Trash`. Walking
        // in would resurrect it as a recovery card.
        let trashed = stale_session(&base, ".Trash/keeper-rec x", ManifestStatus::Recording, 1);
        let good = stale_session(&base, "2026/keeper-rec kept", ManifestStatus::Recording, 1);

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(recovered, vec![good], "a dot directory is never walked");
        assert_eq!(
            SessionManifest::load(&trashed)
                .expect("reload trashed")
                .status,
            ManifestStatus::Recording,
            "the trashed session's manifest must be byte-untouched"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recover_walks_a_directory_whose_manifest_does_not_load() {
        let base = fresh_temp_dir("recover-lid");
        // The year folder the default template writes, holding a
        // `manifest.json` that does not parse — a write a crash truncated, or a
        // file a user dropped there. Treated as a session it becomes a LID: the
        // real recording below it could never be salvaged again, by this pass
        // or any later one.
        let good = stale_session(&base, "2026/keeper-rec real", ManifestStatus::Recording, 2);
        let lid = base.join("2026");
        std::fs::write(lid.join("manifest.json"), b"{").expect("unloadable manifest");

        let recovered = recover_orphaned_sessions(&base, &no_folder_is_active);
        assert_eq!(
            recovered,
            vec![good.clone()],
            "the directory is walked rather than mistaken for a session, so the session below it still recovers"
        );
        assert_eq!(
            SessionManifest::load(&good)
                .expect("reload the real session")
                .status,
            ManifestStatus::Recovered
        );
        // Walking on is the whole point: the walk logs the unloadable manifest
        // and neither stops nor rewrites it.
        assert_eq!(
            std::fs::read(lid.join("manifest.json")).expect("the unloadable manifest's bytes"),
            b"{",
            "an unloadable manifest is logged and left byte-untouched"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_recording_spends_nothing_of_the_visit_budget() {
        let base = fresh_temp_dir("recover-many");
        let elsewhere = |name: &str| {
            let folder = base.join(name);
            std::fs::create_dir_all(folder.join("inside")).expect("folder");
            std::fs::write(folder.join("audio.mp3"), b"sound").expect("audio");
            let document = serde_json::json!({
                "schema": "keeper.recording.v1", "source": "omi", "source_id": name, "revision": 1,
                "audio": "audio.mp3", "recorded_at": "2026-12-24T14:02:36-08:00",
                "ended_at": "2026-12-24T14:08:48-08:00", "duration_ms": 372_000,
                "time_quality": "good", "device": { "name": "Omi" }, "overlaps": []
            });
            std::fs::write(folder.join("recording.json"), document.to_string()).expect("document");
            assert!(matches!(outside::read(&folder), Ok(Some(_))), "{name}");
        };
        for index in 0..5 {
            stale_session(
                &base,
                &format!("2026/finished {index}"),
                ManifestStatus::Finalized,
                1,
            );
            elsewhere(&format!("2026/elsewhere {index}"));
        }
        let crashed = stale_session(&base, "2026/crashed", ManifestStatus::Recording, 1);

        // The year's folder is the only directory here that is no recording.
        assert_eq!(
            recover_orphaned_sessions_within(&base, &no_folder_is_active, 1).finished,
            vec![crashed]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_walk_ends_at_its_ceiling_whatever_the_folders_are() {
        let mut budget = WalkBudget::new(1);
        assert!(budget.visit());
        assert!(!budget.visit(), "one that is no recording was granted");
        assert!((0..RECOVERY_MAX_FOLDERS).all(|_| budget.folder()));
        assert!(!budget.folder());
        assert!(!budget.folder(), "and it stays over");
    }

    #[test]
    fn recover_stops_at_the_visit_budget_and_returns_what_it_found() {
        let base = fresh_temp_dir("recover-visits");
        // A destination root that turned out to be wide rather than deep — the
        // Photos library the visit budget exists for. One session sits in the
        // root itself and is therefore examined in the first `read_dir` pass,
        // whatever order the filesystem lists it in; forty more sit two levels
        // down, where a truncated walk never reaches them.
        let early = stale_session(&base, "keeper-rec early", ManifestStatus::Recording, 1);
        let buried: Vec<_> = (0..40)
            .map(|index| {
                stale_session(
                    &base,
                    &format!("wide-{index:04}/deep/keeper-rec buried"),
                    ManifestStatus::Recording,
                    1,
                )
            })
            .collect();

        // The real [`RECOVERY_MAX_VISITS`] would need a fixture of four
        // thousand directories to exercise, so the budget's behaviour is proven
        // through the private entry point the public one delegates to, with a
        // budget of exactly the root's forty directories that are no session:
        // everything in the root is examined, and the walk stops at the first
        // directory below it.
        let recovered = recover_orphaned_sessions_within(&base, &no_folder_is_active, 40).finished;
        assert_eq!(
            recovered,
            vec![early.clone()],
            "the budget truncates the walk — what was already found is still returned, and nothing errors"
        );
        for folder in &buried {
            assert_eq!(
                SessionManifest::load(folder)
                    .expect("reload a buried session")
                    .status,
                ManifestStatus::Recording,
                "a session the budget cut the walk short of is left untouched"
            );
        }

        // The same tree under the real budget: nothing about the fixture was
        // unreachable, so the truncation above was the budget's doing and
        // nothing else. `early` is already `recovered`, so this run returns
        // exactly the forty the truncated one could not reach.
        let mut expected = buried;
        expected.sort();
        assert_eq!(
            recover_orphaned_sessions(&base, &no_folder_is_active),
            expected
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- dependency firewall (AD-33) ---------------------------------------

    /// A recorder that was ended leaves what a crash leaves, and it is closed at once by
    /// the same rule; a session that is over is not touched.
    #[test]
    fn an_abandoned_session_is_closed_and_a_finished_one_left_alone() {
        let place = tempfile::tempdir().expect("place");
        let folder = place.path().join("call");
        let mut manifest = SessionManifest::create(
            folder.clone(),
            CaptureTarget::audio_only(),
            SessionDevices {
                system_audio: false,
                microphone: true,
                camera: false,
            },
        )
        .expect("session");
        std::fs::write(
            folder.join("audio-0000.m4a.partial"),
            unflushed_segment_bytes(),
        )
        .expect("partial");
        let close = |folder: &Path| hold(folder).map(|mut held| held.finish());
        assert_eq!(close(&folder), Ok(Unfinished::Finished));
        let closed = SessionManifest::load(&folder).expect("manifest");
        assert_eq!(closed.status, ManifestStatus::Recovered);
        assert!(!folder.join("audio-0000.m4a.partial").exists());

        manifest.status = ManifestStatus::Finalized;
        manifest.write().expect("written");
        assert_eq!(close(&folder), Err(Unfinished::Over));
        let left = SessionManifest::load(&folder).expect("manifest");
        assert_eq!(left.status, ManifestStatus::Finalized);
        assert_eq!(
            close(place.path()),
            Err(Unfinished::Missing),
            "no session at all"
        );
        assert!(!folder.join(".manifest.json.tmp").exists());
    }

    /// The recording core must carry NO Tauri-shell, Apple-framework, or
    /// Objective-C-runtime token — the platform seam lives only in
    /// `keeper/src/recorder.rs` under `#[cfg(desktop)]`. Build the forbidden tokens by
    /// concatenation so they do NOT appear as contiguous substrings in this very file
    /// (the scan reads this file), mirroring
    /// `signals::tests::presence_is_withheld_everywhere`.
    #[test]
    fn dependency_firewall_holds() {
        let shell_crate = format!("ta{}ri", "u");
        let apple_runtime = format!("ob{}c", "j");
        let apple_bindings = format!("ob{}2", "jc");
        let screencapturekit = format!("Screen{}Kit", "Capture");
        let avfoundation = format!("AV{}", "Foundation");
        let core_graphics = format!("Core{}", "Graphics");
        // Also ban the two ways a process spawn could leak in — this is the core
        // AD-33 invariant ("never holds a process handle", no sidecar spawn), which
        // the shell/Apple-framework tokens above do NOT cover. The platform port
        // (`keeper/src/recorder.rs`) owns spawning; this module must never import a
        // process API. (Built by concatenation so they never self-match; the plain
        // English word for a running program in the doc comments is not banned.)
        let tokio_process = format!("tokio::pro{}", "cess");
        let std_process = format!("std::pro{}", "cess");
        let forbidden = [
            shell_crate.as_str(),
            apple_runtime.as_str(),
            apple_bindings.as_str(),
            screencapturekit.as_str(),
            avfoundation.as_str(),
            core_graphics.as_str(),
            tokio_process.as_str(),
            std_process.as_str(),
        ];

        // Anchor on the crate manifest dir (like `signals::tests`), NOT the process
        // CWD — a workspace-root CWD (some nextest/IDE runners) would otherwise make
        // this guard panic spuriously or scan the wrong file and pass vacuously.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/recording.rs");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "read {} for the dependency firewall scan: {e}",
                path.display()
            )
        });
        for token in forbidden {
            assert!(
                !source.contains(token),
                "recording.rs must stay platform-free, but it contains the forbidden token {token:?}"
            );
        }
    }
}
