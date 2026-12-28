//! The `keeper-rec` screen-recording sidecar port (Story 16.2, Epic 16, AD-24,
//! AD-27) — the shell-side impl of [`keeper_recordings::recording::Recorder`].
//!
//! The platform-free session machine, the tolerant NDJSON parser, and the
//! [`Recorder`](keeper_recordings::recording::Recorder) trait all live in
//! [`keeper_recordings::recording`]. This module holds only the platform glue: the desktop
//! impl spawns `keeper-rec` via [`Platform::sidecar_path`] and streams its stdout
//! NDJSON through the core parser into the caller's `on_event` sink; iOS is honest
//! about its absence and returns [`CoreError::Unsupported`].
//!
//! **Mirrors `DesktopBbctlRunner`** (see `ipc.rs`): `tokio::process` spawn, byte-level
//! line reading (a non-UTF-8 line is skipped, never a false EOF), and an
//! [`AbortOnDrop`] guard so the reader task is torn down whenever the `run_session`
//! future is dropped. Unlike bbctl, `keeper-rec` speaks NDJSON on **stdout only** —
//! there is no stderr merge.
//!
//! This story lands the port seam only; no command / IPC surface consumes it yet
//! (that arrives in a later recording story, 16.3+). Until a consumer exists the
//! non-test build sees the port as dead code — an intentional, allowed seam.
#![allow(dead_code)]

use std::sync::Arc;

use keeper_core::error::CoreError;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_core::platform::Platform;
use keeper_core::vm::{RecordingCapabilitiesVm, RecordingSourcesVm, TccPermission};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_recordings::recording::{
    capabilities_request, list_sources_request, parse_capabilities_result, parse_event, parse_log,
    parse_request_camera_result, parse_request_microphone_result,
    parse_request_screen_recording_result, parse_sources_result, quiet_mic_alarm_request,
    request_camera_request, request_microphone_request, request_screen_recording_request,
    response_id, response_protocol_version, start_recording_request, stop_recording_request,
    verify_protocol_version, RecordingEvent, SessionParams, SidecarLogLevel,
};

use keeper_recordings::session_lock::SessionLock;

use crate::silence::QuietAlarm;

/// The logical sidecar name for the first-party Swift capture sidecar (Story 16.1).
/// Resolved per-arch next to the executable via [`Platform::sidecar_path`]
/// (`keeper-rec-aarch64-apple-darwin`).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const KEEPER_REC_SIDECAR_NAME: &str = "keeper-rec";

/// Aborts the wrapped task when dropped — tears down the `keeper-rec` stdout reader
/// task whenever the `run_session` future is dropped (early return or a driver
/// cancel), leaving no reader task or pipe fd leaked. The `keeper-rec` **process**
/// is killed on the same drop by `Command::kill_on_drop(true)` (a live capture
/// daemon must never be orphaned when the session future is cancelled — unlike the
/// short-lived launch-and-leave `bbctl` CLI); on the normal EOF path the process is
/// reaped and its exit status inspected below.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct AbortOnDrop(tokio::task::JoinHandle<()>);

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The fixed correlation id for the one-shot `getCapabilities` round-trip. Each
/// request/response call spawns a fresh sidecar, so a constant id is unambiguous
/// (a persistent multi-request session is 16.6's concern).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const CAPABILITIES_REQUEST_ID: u64 = 1;

/// The fixed correlation id for the one-shot `listSources` round-trip.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const LIST_SOURCES_REQUEST_ID: u64 = 2;

/// The fixed correlation id for the one-shot `requestScreenRecording` round-trip
/// (Story 16.5).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const REQUEST_SCREEN_RECORDING_REQUEST_ID: u64 = 3;

/// The fixed correlation id for the session-opening `startRecording` request
/// (Story 16.6). Each session is a fresh sidecar spawn, so a constant is
/// unambiguous; the id-carrying acknowledgement is skipped by the event reader
/// ([`parse_event`] recognizes only `event` lines).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const START_RECORDING_REQUEST_ID: u64 = 4;

/// The fixed correlation id for the session-closing `stop` request (Story 16.6).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const STOP_RECORDING_REQUEST_ID: u64 = 5;

/// The fixed correlation id for the one-shot `requestMicrophone` round-trip
/// (Story 19.3).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const REQUEST_MICROPHONE_REQUEST_ID: u64 = 6;

/// The fixed correlation id for the one-shot `requestCamera` round-trip
/// (Story 20.1).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const REQUEST_CAMERA_REQUEST_ID: u64 = 7;

/// The id of the one-line `quietMicAlarm` request; its answer is not waited for.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const QUIET_MIC_ALARM_REQUEST_ID: u64 = 8;

/// The bound on one permission pre-flight round-trip against the sidecar (Story
/// 16.5; closes the deferred unbounded-`request_response` spinner risk). The
/// pre-flight re-runs on every focus/return, so a wedged sidecar must resolve a
/// clean error rather than pending forever — the exact "spinner waiting on a
/// grant that will never come" the story exists to prevent. Generous versus the
/// expected millisecond round-trip (`CGRequestScreenCaptureAccess` returns
/// immediately; the OS prompt is posted asynchronously), tight enough that the
/// Recording view recovers promptly.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const PREFLIGHT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The bound on the `requestMicrophone` round-trip (Story 19.3, AD-36). Unlike
/// `CGRequestScreenCaptureAccess` (which returns immediately),
/// `AVCaptureDevice.requestAccess` resolves only once the user answers the OS
/// prompt — the round-trip legitimately waits on a human decision, so the
/// pre-flight's 5 s bound would kill the sidecar mid-prompt. Two minutes is
/// generous for a modal prompt while still guaranteeing a wedged sidecar
/// resolves a clean error instead of pending forever.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const MIC_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Bound a pre-flight round-trip future with `timeout` (Story 16.5): on expiry
/// the future is dropped — `kill_on_drop` reaps the wedged sidecar — and a clean
/// [`RecordingError::SidecarFailed`](keeper_core::error::RecordingError::SidecarFailed)
/// names the unanswered method. The timeout lives here in the shell only;
/// `keeper-core` stays tokio-free.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn bounded<T>(
    method: &str,
    timeout: std::time::Duration,
    round_trip: impl std::future::Future<Output = Result<T, CoreError>>,
) -> Result<T, CoreError> {
    use keeper_core::error::RecordingError;

    match tokio::time::timeout(timeout, round_trip).await {
        Ok(result) => result,
        Err(_) => Err(CoreError::Recording(RecordingError::SidecarFailed(
            format!(
                "keeper-rec did not answer {method} within {:.1}s",
                timeout.as_secs_f64()
            ),
        ))),
    }
}

/// One id-correlated NDJSON-RPC round-trip against the `keeper-rec` sidecar at
/// `path` (Story 16.4, AD-34): spawn with **stdin piped + stdout piped +
/// `kill_on_drop`**, write the single `request_line` and flush, read stdout lines
/// byte-level until [`response_id`] matches `id` (skipping interleaved unsolicited
/// events, garbage, and non-UTF-8 lines — never a false EOF), then close stdin so
/// the sidecar's request loop reaches EOF and exits, and reap.
///
/// A response that arrived is honored even if a late non-zero exit follows (the
/// answer is the contract; the exit code is bookkeeping). With no response, the
/// most informative failure surfaces: a spawn/IO fault or non-zero exit as
/// [`RecordingError::SidecarFailed`](keeper_core::error::RecordingError::SidecarFailed),
/// a clean exit without an answer as
/// [`RecordingError::Protocol`](keeper_core::error::RecordingError::Protocol).
/// Never a panic. (`run_session` pipes stdin too since 16.6 — it carries the
/// start/stop requests — but stays a separate, streaming code path.)
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn request_response(
    path: &std::path::Path,
    request_line: &str,
    id: u64,
) -> Result<String, CoreError> {
    use keeper_core::error::RecordingError;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut child = tokio::process::Command::new(path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        // Kill the sidecar if this future is dropped mid-round-trip (caller
        // cancel / app quit) — never orphan a spawned child.
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            CoreError::Recording(RecordingError::SidecarFailed(format!(
                "could not launch keeper-rec: {e}"
            )))
        })?;

    let mut stdin = child.stdin.take().ok_or_else(|| {
        CoreError::Recording(RecordingError::SidecarFailed(
            "could not open keeper-rec stdin".to_owned(),
        ))
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        CoreError::Recording(RecordingError::SidecarFailed(
            "could not capture keeper-rec stdout".to_owned(),
        ))
    })?;

    // One request line, newline-framed, flushed. A write failure (e.g. the
    // sidecar died instantly) surfaces honestly below via the no-response path,
    // but the write error itself is the most precise cause — surface it.
    let mut framed = request_line.as_bytes().to_vec();
    framed.push(b'\n');
    if let Err(e) = async {
        stdin.write_all(&framed).await?;
        stdin.flush().await
    }
    .await
    {
        return Err(CoreError::Recording(RecordingError::SidecarFailed(
            format!("could not write the keeper-rec request: {e}"),
        )));
    }

    // Read byte-level lines until the id-correlated response. A non-UTF-8 line is
    // decoded lossily and skipped by the id check — never a false EOF. A read
    // error ends the stream; the no-response arm below reports it.
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut response: Option<String> = None;
    let mut read_fault: Option<String> = None;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let trimmed = line.trim_end_matches(['\n', '\r']);
                if response_id(trimmed) == Some(id) {
                    response = Some(trimmed.to_owned());
                    break;
                }
                // Interleaved unsolicited event / garbage / other-id line — skip.
            }
            Err(e) => {
                read_fault = Some(e.to_string());
                break;
            }
        }
    }

    // Close stdin (EOF) so the sidecar's request loop exits, then reap. An
    // already-received response is honored even on a late non-zero exit.
    drop(stdin);
    let status = child.wait().await;
    if let Some(line) = response {
        if let Ok(exit) = &status {
            if !exit.success() {
                tracing::debug!(
                    request_id = id,
                    %exit,
                    "keeper-rec answered, then exited non-zero; honoring the response"
                );
            }
        }
        return Ok(line);
    }
    match (read_fault, status) {
        (Some(fault), _) => Err(CoreError::Recording(RecordingError::SidecarFailed(
            format!("keeper-rec stdout read failed before request {id} was answered: {fault}"),
        ))),
        (None, Err(e)) => Err(CoreError::Recording(RecordingError::SidecarFailed(
            format!("keeper-rec did not exit cleanly: {e}"),
        ))),
        (None, Ok(exit)) if !exit.success() => Err(CoreError::Recording(
            RecordingError::SidecarFailed(format!(
                "keeper-rec exited with failure status {exit} before answering request {id}"
            )),
        )),
        (None, Ok(_)) => Err(CoreError::Recording(RecordingError::Protocol(format!(
            "keeper-rec closed its stream without answering request {id}"
        )))),
    }
}

/// The `getCapabilities` round-trip + protocol-version handshake against the
/// sidecar at `path` (Story 16.4). Split from the trait method so the fake-
/// executable harness can drive the real body without a bundled sidecar.
/// Bounded by `timeout` (Story 16.5) — the trait method passes
/// [`PREFLIGHT_TIMEOUT`]; tests pass a short bound to exercise the hang path.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn fetch_capabilities(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<RecordingCapabilitiesVm, CoreError> {
    let line = bounded(
        "getCapabilities",
        timeout,
        request_response(
            path,
            &capabilities_request(CAPABILITIES_REQUEST_ID),
            CAPABILITIES_REQUEST_ID,
        ),
    )
    .await?;
    // Verify the protocol version BEFORE validating the full result shape. A real
    // version bump usually also changes the result shape, so parsing the whole VM
    // first would fail with an opaque `Protocol` fault ("missing permissions") on a
    // future sidecar — defeating the handshake. Extract just the version, verify it
    // (mismatch → honest `Unsupported`), and only then parse the v1 shape.
    let version = response_protocol_version(&line).map_err(CoreError::Recording)?;
    verify_protocol_version(version)?;
    let vm = parse_capabilities_result(&line).map_err(CoreError::Recording)?;
    Ok(vm)
}

/// The `listSources` round-trip against the sidecar at `path` (Story 16.4 →
/// 19.1). No version handshake here — `getCapabilities` owns it. Bounded by
/// `timeout` (Story 19.1): enumeration is now async on the sidecar
/// (`SCShareableContent.current`), so a wedged sidecar must resolve a clean
/// error rather than hanging the picker's ~3s poll — the same anti-spinner
/// guard [`fetch_capabilities`] uses. Split from the trait method so the
/// fake-executable harness can drive the real body.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn fetch_sources(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<RecordingSourcesVm, CoreError> {
    let line = bounded(
        "listSources",
        timeout,
        request_response(
            path,
            &list_sources_request(LIST_SOURCES_REQUEST_ID),
            LIST_SOURCES_REQUEST_ID,
        ),
    )
    .await?;
    parse_sources_result(&line).map_err(CoreError::Recording)
}

/// The `requestScreenRecording` round-trip against the sidecar at `path` (Story
/// 16.5, AD-36): the sidecar calls `CGRequestScreenCaptureAccess` (TCC attributes
/// the request to keeper because the sidecar is keeper's own child process) and
/// answers `{granted}`. Bounded by `timeout` like [`fetch_capabilities`]. Split
/// from the trait method so the fake-executable harness can drive the real body.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn fetch_request_screen_recording(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<bool, CoreError> {
    let line = bounded(
        "requestScreenRecording",
        timeout,
        request_response(
            path,
            &request_screen_recording_request(REQUEST_SCREEN_RECORDING_REQUEST_ID),
            REQUEST_SCREEN_RECORDING_REQUEST_ID,
        ),
    )
    .await?;
    parse_request_screen_recording_result(&line).map_err(CoreError::Recording)
}

/// The `requestMicrophone` round-trip against the sidecar at `path` (Story
/// 19.3, FR-69, AD-36): the sidecar calls `AVCaptureDevice.requestAccess(for:
/// .audio)` (TCC attributes the request to keeper because the sidecar is
/// keeper's own child process; the usage string lives in keeper's Info.plist)
/// and answers `{status}` — the authoritative post-request tri-state, reported
/// only once the user has answered the prompt (or immediately when the state
/// was already decided). Bounded by `timeout` — the trait method passes
/// [`MIC_PROMPT_TIMEOUT`], not the millisecond-scale pre-flight bound, because
/// the answer legitimately waits on a human. Split from the trait method so
/// the fake-executable harness can drive the real body.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn fetch_request_microphone(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<TccPermission, CoreError> {
    let line = bounded(
        "requestMicrophone",
        timeout,
        request_response(
            path,
            &request_microphone_request(REQUEST_MICROPHONE_REQUEST_ID),
            REQUEST_MICROPHONE_REQUEST_ID,
        ),
    )
    .await?;
    parse_request_microphone_result(&line).map_err(CoreError::Recording)
}

/// The `requestCamera` round-trip against the sidecar at `path` (Story 20.1,
/// FR-70, AD-36): the sidecar calls `AVCaptureDevice.requestAccess(for:
/// .video)` (TCC attributes the request to keeper because the sidecar is
/// keeper's own child process; the usage string is keeper's
/// `NSCameraUsageDescription`) and answers `{status}` — the authoritative
/// post-request tri-state, reported only once the user has answered the
/// prompt (or immediately when the state was already decided). Bounded by
/// `timeout` — the trait method reuses the [`MIC_PROMPT_TIMEOUT`] human-scale
/// bound, because the answer legitimately waits on a human. Split from the
/// trait method so the fake-executable harness can drive the real body.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn fetch_request_camera(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<TccPermission, CoreError> {
    let line = bounded(
        "requestCamera",
        timeout,
        request_response(
            path,
            &request_camera_request(REQUEST_CAMERA_REQUEST_ID),
            REQUEST_CAMERA_REQUEST_ID,
        ),
    )
    .await?;
    parse_request_camera_result(&line).map_err(CoreError::Recording)
}

/// The desktop (macOS) [`Recorder`](keeper_recordings::recording::Recorder) impl (Story
/// 16.2, AD-24). `is_available` is simply whether the `keeper-rec` sidecar resolves;
/// `run_session` spawns it via `tokio::process` on the resolved path — no
/// `tauri-plugin-shell`, no new capability.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub struct DesktopRecorder {
    platform: Arc<dyn Platform>,
    /// What says that a session is still written ([`keeper_recordings::session_lock`]): the sidecar
    /// inherits it, and may outlive this process.
    lock: Option<Arc<SessionLock>>,
    /// How the person says that they know of a silent microphone.
    quiet: QuietAlarm,
    waits: Waits,
}

/// How long the sidecar is waited for, before it has captured anything.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Debug)]
struct Waits {
    /// From the request to the first sound or picture: a microphone may open and never
    /// give one, and the sidecar says nothing of that.
    first: std::time::Duration,
    /// From the word to stop to its end; and then from its kill to the end of its words.
    end: std::time::Duration,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Default for Waits {
    fn default() -> Self {
        Self {
            first: std::time::Duration::from_secs(15),
            end: std::time::Duration::from_secs(4),
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl DesktopRecorder {
    /// Construct a recorder sharing the app's platform port (for sidecar resolution).
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            lock: None,
            quiet: QuietAlarm::default(),
            waits: Waits::default(),
        }
    }

    /// The same recorder, for the one session that `lock` is of and `quiet` speaks to.
    pub fn for_session(&self, lock: Option<Arc<SessionLock>>, quiet: QuietAlarm) -> Self {
        Self {
            platform: Arc::clone(&self.platform),
            lock,
            quiet,
            waits: self.waits,
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl keeper_recordings::recording::Recorder for DesktopRecorder {
    fn is_available(&self) -> bool {
        self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME).is_ok()
    }

    async fn run_session(
        &self,
        params: SessionParams,
        stop: impl std::future::Future<Output = ()> + Send + 'static,
        mut on_event: Box<dyn FnMut(RecordingEvent) + Send>,
    ) -> Result<(), CoreError> {
        use keeper_core::error::RecordingError;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        // An unresolvable sidecar is the honest not-available path — return the
        // existing `Unsupported` verbatim (matching `sidecar_path` honesty), never a
        // new variant, never a spawn, never a panic.
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;

        let mut command = tokio::process::Command::new(&path);
        command
            // Piped stdin carries the `startRecording` request and, when `stop`
            // resolves, the graceful `stop` request (Story 16.6). Held open for
            // the whole session — the sidecar exits on its own after finalizing.
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            // Kill the capture daemon if this future is dropped before EOF (driver
            // cancel / app quit) — never orphan a live screen-capture process.
            .kill_on_drop(true);
        let mut child = launch(&mut command, self.lock.as_deref()).map_err(|e| {
            CoreError::Recording(RecordingError::SidecarFailed(format!(
                "could not launch keeper-rec: {e}"
            )))
        })?;

        let mut stdin = child.stdin.take().ok_or_else(|| {
            CoreError::Recording(RecordingError::SidecarFailed(
                "could not open keeper-rec stdin".to_owned(),
            ))
        })?;

        let stdout = child.stdout.take().ok_or_else(|| {
            CoreError::Recording(RecordingError::SidecarFailed(
                "could not capture keeper-rec stdout".to_owned(),
            ))
        })?;

        // The last look before anything is captured. Nothing was asked of the sidecar, so
        // it ends with this, and the session never began: whoever began it takes it back.
        let mut stop = Box::pin(stop);
        let has_come = |context: &mut std::task::Context<'_>| {
            let asked = std::future::Future::poll(stop.as_mut(), context);
            std::task::Poll::Ready(asked.is_ready())
        };
        if std::future::poll_fn(has_come).await {
            return Ok(());
        }

        // Fire the start request. A write failure here means the sidecar died at
        // spawn — surface it as the honest sidecar failure it is.
        let start_line = format!(
            "{}\n",
            start_recording_request(START_RECORDING_REQUEST_ID, &params)
        );
        stdin.write_all(start_line.as_bytes()).await.map_err(|e| {
            CoreError::Recording(RecordingError::SidecarFailed(format!(
                "could not send startRecording to keeper-rec: {e}"
            )))
        })?;
        stdin.flush().await.map_err(|e| {
            CoreError::Recording(RecordingError::SidecarFailed(format!(
                "could not flush startRecording to keeper-rec: {e}"
            )))
        })?;

        // Stream `Vec<u8>` lines byte-level so a non-UTF-8 line is skipped (decoded
        // lossily below), never treated as a false EOF. Wrapped in `AbortOnDrop` so
        // the reader is torn down whenever this future is dropped, never leaking.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let _reader = AbortOnDrop(tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(buf.clone()).is_err() {
                            break;
                        }
                    }
                    // A read error ends the stream only — never treated as a panic.
                    Err(_) => break,
                }
            }
        }));

        // Consume NDJSON lines, forwarding each recognized event as it arrives. An
        // unrecognized / malformed line parses to `None` and is dropped. Every
        // warning and failure is also written to `keeper.log`, and the sidecar's
        // own `log` lines (which microphone it opened, what it switched to)
        // go only there: a recording that went wrong has to leave evidence
        // behind, not just a sticky banner that ends with the session.
        //
        // `stdin` stays open until the sidecar exits on its own: closing it would EOF its
        // request loop early. The caller's stop goes there as the graceful `stop` request.
        let mut heard = false;
        let mut stopped = false;
        let mut gave_up = false;
        let mut killed = false;
        // Only for as long as nothing was captured: a session that records has no end but
        // its own and the caller's.
        let mut by = tokio::time::Instant::now() + self.waits.first;
        loop {
            // What came is heard before a time that is over: the first sound that arrives
            // in the moment of giving up makes it a recording, and then it is only that.
            let raw = tokio::select! {
                biased;
                raw = rx.recv() => raw,
                () = &mut stop, if !stopped => {
                    stopped = true;
                    by = by.min(tokio::time::Instant::now() + self.waits.end);
                    ask_to_stop(&mut stdin).await;
                    continue;
                }
                () = self.quiet.asked() => {
                    say(&mut stdin, &quiet_mic_alarm_request(QUIET_MIC_ALARM_REQUEST_ID)).await;
                    continue;
                }
                () = tokio::time::sleep_until(by), if !heard => {
                    by = tokio::time::Instant::now() + self.waits.end;
                    if !stopped {
                        tracing::warn!(target: "keeper::recording", "keeper-rec captured nothing in its time; it is stopped");
                        (stopped, gave_up) = (true, true);
                        ask_to_stop(&mut stdin).await;
                    } else if !killed {
                        tracing::warn!(target: "keeper::recording", "keeper-rec does not end; it is killed");
                        killed = true;
                        let _ = child.start_kill();
                    } else {
                        // Somebody else holds its output open: nothing more is heard.
                        break;
                    }
                    continue;
                }
            };
            let Some(raw) = raw else { break };
            let line = String::from_utf8_lossy(&raw);
            let trimmed = line.trim_end_matches(['\n', '\r']);
            if trimmed.is_empty() {
                continue;
            }
            if let Some(log) = parse_log(trimmed) {
                match log.level {
                    SidecarLogLevel::Info => {
                        tracing::info!(target: "keeper::recording", "keeper-rec: {}", log.message);
                    }
                    SidecarLogLevel::Warn => {
                        tracing::warn!(target: "keeper::recording", "keeper-rec: {}", log.message);
                    }
                }
                continue;
            }
            if let Some(event) = parse_event(trimmed) {
                match &event {
                    RecordingEvent::Warning { code, message } => tracing::warn!(
                        target: "keeper::recording",
                        code = %code,
                        "recording warning: {message}"
                    ),
                    RecordingEvent::WarningChanged {
                        code,
                        message,
                        quiet,
                    } => tracing::warn!(
                        target: "keeper::recording",
                        code = %code,
                        quiet,
                        "recording warning goes on: {message}"
                    ),
                    RecordingEvent::WarningEnded { code, message, .. } => tracing::warn!(
                        target: "keeper::recording",
                        code = %code,
                        "recording warning is over: {message}"
                    ),
                    RecordingEvent::Failed { message } => {
                        tracing::error!(target: "keeper::recording", "recording failed: {message}");
                    }
                    _ => {}
                }
                heard |= matches!(event, RecordingEvent::CaptureStarted);
                // It may say why it could not begin; how a session ended that never began
                // is nobody's news.
                let is_news = heard
                    || match &event {
                        RecordingEvent::PreflightStarted | RecordingEvent::Warning { .. } => true,
                        RecordingEvent::Failed { .. } => !gave_up,
                        _ => false,
                    };
                if is_news {
                    on_event(event);
                }
            }
        }

        // The stream reached EOF (the sidecar is exiting) — reap AND inspect the
        // status. A reap failure or a non-success exit is a sidecar failure surfaced
        // honestly: a `keeper-rec` that crashes/exits non-zero without having emitted
        // an `error` line must NOT resolve as a clean success. Never a panic. One that
        // was given up is killed with this where it still is.
        let ended = if heard {
            Ok(child.wait().await)
        } else {
            match tokio::time::timeout(self.waits.end, child.wait()).await {
                // It says nothing more and is still there.
                Err(_) => {
                    gave_up |= !stopped;
                    stopped = true;
                    let _ = child.start_kill();
                    tokio::time::timeout(self.waits.end, child.wait()).await
                }
                ended => ended,
            }
        };
        if stopped && !heard {
            if gave_up {
                on_event(RecordingEvent::Failed {
                    message: nothing_came(&params).to_owned(),
                });
            }
            return Ok(());
        }
        let status = ended
            .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
            .map_err(|e| {
                CoreError::Recording(RecordingError::SidecarFailed(format!(
                    "keeper-rec did not exit cleanly: {e}"
                )))
            })?;
        if !status.success() {
            return Err(CoreError::Recording(RecordingError::SidecarFailed(
                format!("keeper-rec exited with failure status: {status}"),
            )));
        }
        Ok(())
    }

    async fn get_capabilities(&self) -> Result<RecordingCapabilitiesVm, CoreError> {
        // An unresolvable sidecar is the honest not-available path — `Unsupported`
        // verbatim from `sidecar_path`, never a spawn, never a panic.
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;
        fetch_capabilities(&path, PREFLIGHT_TIMEOUT).await
    }

    async fn list_sources(&self) -> Result<RecordingSourcesVm, CoreError> {
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;
        fetch_sources(&path, PREFLIGHT_TIMEOUT).await
    }

    async fn request_screen_recording(&self) -> Result<bool, CoreError> {
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;
        fetch_request_screen_recording(&path, PREFLIGHT_TIMEOUT).await
    }

    async fn request_microphone(&self) -> Result<TccPermission, CoreError> {
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;
        fetch_request_microphone(&path, MIC_PROMPT_TIMEOUT).await
    }

    async fn request_camera(&self) -> Result<TccPermission, CoreError> {
        let path = self.platform.sidecar_path(KEEPER_REC_SIDECAR_NAME)?;
        // The camera prompt is the same human-scale wait as the mic's —
        // reuse the one 120 s bound (Story 20.1).
        fetch_request_camera(&path, MIC_PROMPT_TIMEOUT).await
    }
}

/// The graceful `stop` request. Best-effort: if the sidecar already exited, the pipe is
/// broken and the session is ending anyway.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn ask_to_stop(stdin: &mut tokio::process::ChildStdin) {
    say(stdin, &stop_recording_request(STOP_RECORDING_REQUEST_ID)).await;
}

/// One request to a sidecar that runs; whether it hears it is not waited for.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn say(stdin: &mut tokio::process::ChildStdin, request: &str) {
    use tokio::io::AsyncWriteExt as _;
    let _ = stdin.write_all(format!("{request}\n").as_bytes()).await;
    let _ = stdin.flush().await;
}

/// What a person is told where nothing was captured for as long as a start may take.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn nothing_came(params: &SessionParams) -> &'static str {
    if params.audio_only && params.microphone.is_some() {
        "The microphone gave no sound. Look whether it is connected, or choose another one."
    } else {
        "Nothing came to record: neither a picture nor a sound."
    }
}

/// Start the sidecar with the session's lock, where there is one.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn launch(
    command: &mut tokio::process::Command,
    lock: Option<&SessionLock>,
) -> std::io::Result<tokio::process::Child> {
    #[cfg(unix)]
    if let Some(lock) = lock {
        return lock.hand_over(|| command.spawn())?;
    }
    #[cfg(not(unix))]
    let _ = lock;
    command.spawn()
}

/// The phone and tablet [`Recorder`](keeper_recordings::recording::Recorder) impl (Story
/// 16.2, AD-27; Android since Epic 98, story 98.3). Recording is desktop-macOS-only —
/// an iPhone or an Android device never records, so this is honest about its
/// absence: `is_available` is `false` and `run_session` returns
/// [`CoreError::Unsupported`], never a spawn, never a panic.
pub struct MobileRecorder;

impl MobileRecorder {
    /// As the desktop's: there is no session to lock here.
    pub fn for_session(&self, _lock: Option<Arc<SessionLock>>, _quiet: QuietAlarm) -> Self {
        Self
    }

    /// The one refusal every phone and tablet gives for recording — this
    /// recorder's and `ipc::device_ulid`'s mobile twin's alike.
    pub fn refused() -> CoreError {
        CoreError::Unsupported("recording is not available on a phone or tablet".to_owned())
    }
}

impl keeper_recordings::recording::Recorder for MobileRecorder {
    fn is_available(&self) -> bool {
        false
    }

    async fn run_session(
        &self,
        _params: keeper_recordings::recording::SessionParams,
        _stop: impl std::future::Future<Output = ()> + Send + 'static,
        _on_event: Box<dyn FnMut(keeper_recordings::recording::RecordingEvent) + Send>,
    ) -> Result<(), CoreError> {
        Err(Self::refused())
    }

    async fn get_capabilities(&self) -> Result<RecordingCapabilitiesVm, CoreError> {
        Err(Self::refused())
    }

    async fn list_sources(&self) -> Result<RecordingSourcesVm, CoreError> {
        Err(Self::refused())
    }

    async fn request_screen_recording(&self) -> Result<bool, CoreError> {
        Err(Self::refused())
    }

    async fn request_microphone(&self) -> Result<TccPermission, CoreError> {
        Err(Self::refused())
    }

    async fn request_camera(&self) -> Result<TccPermission, CoreError> {
        Err(Self::refused())
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
    use super::*;
    use keeper_core::vm::NotifyTarget;
    use keeper_recordings::recording::Recorder;

    /// Where the sidecar is, if there is one.
    struct TestPlatform(Option<std::path::PathBuf>);

    impl Platform for TestPlatform {
        fn data_dir(&self) -> Result<std::path::PathBuf, CoreError> {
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
        fn notify(
            &self,
            _title: &str,
            _body: &str,
            _target: &NotifyTarget,
        ) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, name: &str) -> Result<std::path::PathBuf, CoreError> {
            // As a slow lookup: a stop may come while it lasts.
            std::thread::sleep(std::time::Duration::from_millis(20));
            self.0.clone().ok_or_else(|| {
                CoreError::Unsupported(format!("sidecar {name:?} not found next to the executable"))
            })
        }
        fn exclude_from_backup(&self, _path: &std::path::Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    /// In the dev/CI test env there is no bundled `keeper-rec` sidecar next to the
    /// test binary, so `sidecar_path("keeper-rec")` returns `Unsupported` and the
    /// recorder must honestly report `is_available() == false` — exercising the seam
    /// without hardware, never a panic. (`run_session` returning `Unsupported` in the
    /// same env is covered by the AC; it is not spawned here.)
    #[test]
    fn desktop_recorder_is_unavailable_without_bundled_sidecar() {
        let recorder = DesktopRecorder::new(Arc::new(TestPlatform(None)));
        assert!(
            !recorder.is_available(),
            "no bundled keeper-rec in the test env → is_available() must be false"
        );
    }

    /// The stop came while the start still looked for what to record with: the sidecar is
    /// asked for nothing, and the session says nothing of itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_before_the_request_captures_nothing() {
        let place = tempfile::tempdir().expect("place");
        let asked = place.path().join("asked");
        let script = format!(
            "#!/bin/sh\nread line && echo \"$line\" > {}\necho '{{\"event\":\"state\",\"state\":\"recording\"}}'\n",
            asked.display()
        );
        let sidecar = FakeSidecar::write("stopped-at-once", &script);
        let recorder = DesktopRecorder::new(Arc::new(TestPlatform(Some(sidecar.0.clone()))));
        let params = || audio_from_a_microphone(place.path());
        for stopped in [true, false] {
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let told = Arc::clone(&events);
            let stop = async move {
                if !stopped {
                    std::future::pending::<()>().await;
                }
            };
            let tell = Box::new(move |event| told.lock().expect("events").push(event));
            recorder
                .run_session(params(), stop, tell)
                .await
                .expect("ended");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            assert_eq!(events.lock().expect("events").is_empty(), stopped);
            assert_eq!(asked.exists(), !stopped);
        }
    }

    /// The person says that they know: the sidecar is asked, each time, while it records.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_person_who_knows_is_heard_by_the_sidecar() {
        let place = tempfile::tempdir().expect("place");
        let script = "#!/bin/sh\nread start\necho '{\"event\":\"state\",\"state\":\"preflight\"}'\n\
             echo '{\"event\":\"state\",\"state\":\"recording\"}'\nn=0\nwhile read line; do\n\
             case \"$line\" in *quietMicAlarm*) n=$((n+1)); echo \
             \"{\\\"event\\\":\\\"warningEnded\\\",\\\"code\\\":\\\"micSilent\\\",\\\"message\\\":\\\"$n\\\",\\\"seconds\\\":$n}\";;\n\
             *stop*) exit 0;; esac\ndone\n";
        let sidecar = FakeSidecar::write("knows", script);
        let quiet = QuietAlarm::default();
        let recorder = DesktopRecorder::new(Arc::new(TestPlatform(Some(sidecar.0.clone()))))
            .for_session(None, quiet.clone());
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let session = recorder.run_session(
            audio_from_a_microphone(place.path()),
            async move {
                let _ = stopped.await;
            },
            Box::new(move |event| drop(tell.send(event))),
        );
        let person = async move {
            let mut ended = Vec::new();
            while ended.len() < 2 {
                match told.recv().await.expect("a word") {
                    RecordingEvent::CaptureStarted => quiet.ask(),
                    RecordingEvent::WarningEnded { seconds, .. } => {
                        ended.push(seconds);
                        quiet.ask();
                    }
                    _ => {}
                }
            }
            let _ = stop.send(());
            ended
        };
        let (session, ended) = tokio::join!(session, person);
        session.expect("ended");
        assert_eq!(ended, [Some(1.0), Some(2.0)]);
    }

    #[cfg(unix)]
    fn audio_from_a_microphone(folder: &std::path::Path) -> SessionParams {
        SessionParams {
            output_path: folder.join("audio-0000.m4a").display().to_string(),
            display_id: None,
            application: None,
            system_audio: false,
            microphone: Some(keeper_recordings::recording::MicSelection {
                device_id: None,
                echo_cancellation: false,
            }),
            camera: None,
            segment_mb: 500,
            max_segment_seconds: 0,
            fps: 30,
            codec: "h264".to_owned(),
            scale_percent: 100,
            audio_only: true,
        }
    }

    /// A sidecar that opens its microphone and hears nothing, by what it does then: it is
    /// waited for so long and no longer, whether it listens to the stop or not, and it is
    /// gone after that. One whose first sound comes as it is given up records, and that is
    /// all that is said of it. One that hears in time has all the time there is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_microphone_that_gives_no_sound_is_waited_for_so_long() {
        use std::time::{Duration, Instant};
        const SAYS: &str =
            "says() { echo \"{\\\"event\\\":\\\"state\\\",\\\"state\\\":\\\"$1\\\"}\"; }";
        let nothing = Some(
            "The microphone gave no sound. Look whether it is connected, or choose another one.",
        );
        for (name, does, stops_after, came) in [
            ("deaf", "exec sleep 60", None, nothing),
            ("deaf-with-a-child", "sleep 60 & wait", None, nothing),
            (
                "ends",
                "read stop; says stopping; says finalized",
                None,
                nothing,
            ),
            (
                "fails",
                "read stop; echo '{\"event\":\"error\",\"message\":\"no\"}'",
                None,
                nothing,
            ),
            ("silent", "exec sleep 60 > /dev/null", None, nothing),
            ("stopped", "exec sleep 60", Some(100), None),
            (
                "late",
                "read stop; says recording; says stopping; says finalized",
                None,
                Some("recorded"),
            ),
            (
                "in-time",
                "says recording; sleep 1.2; read stop; says stopping; says finalized",
                Some(1_400),
                Some("recorded"),
            ),
        ] {
            let place = tempfile::tempdir().expect("place");
            let pid = place.path().join("pid");
            let script = format!(
                "#!/bin/sh\n{SAYS}\necho $$ > {}\nread start\nsays preflight\n{does}\n",
                pid.display()
            );
            let sidecar = FakeSidecar::write(name, &script);
            let mut recorder =
                DesktopRecorder::new(Arc::new(TestPlatform(Some(sidecar.0.clone()))));
            recorder.waits = Waits {
                first: Duration::from_millis(500),
                end: Duration::from_millis(400),
            };
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let told = Arc::clone(&events);
            let tell = Box::new(move |event| told.lock().expect("events").push(event));
            let stop = async move {
                match stops_after {
                    Some(after) => tokio::time::sleep(Duration::from_millis(after)).await,
                    None => std::future::pending().await,
                }
            };
            let began = Instant::now();
            let params = audio_from_a_microphone(place.path());
            recorder
                .run_session(params, stop, tell)
                .await
                .expect("ended");
            let took = began.elapsed();
            assert!(took < Duration::from_secs(3), "{name}: {took:?}");
            let events = events.lock().expect("events").clone();
            assert_eq!(events[0], RecordingEvent::PreflightStarted, "{name}");
            match came {
                Some("recorded") => assert_eq!(
                    events[1..],
                    [
                        RecordingEvent::CaptureStarted,
                        RecordingEvent::Stopping,
                        RecordingEvent::Finalized
                    ],
                    "{name}"
                ),
                Some(message) => assert_eq!(
                    events[1..],
                    [RecordingEvent::Failed {
                        message: message.to_owned()
                    }],
                    "{name}"
                ),
                None => assert_eq!(events.len(), 1, "{name}: {events:?}"),
            }
            let pid = std::fs::read_to_string(&pid).expect("it ran");
            let is_there = std::path::Path::new("/proc").join(pid.trim()).exists();
            assert!(!is_there, "{name} is still there");
        }
    }

    /// The sidecar has the session's lock for as long as it lives, whatever became of the
    /// keeper that began it; without one it starts as ever.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_sidecar_inherits_the_lock_of_its_session() {
        use keeper_recordings::session_lock::Taken;
        let place = tempfile::tempdir().expect("place");
        let at = place.path().join("one.lock");
        let lock = SessionLock::take(&at).expect("free");
        let mut command = tokio::process::Command::new("sleep");
        command.arg("30").kill_on_drop(true);
        let other = launch(&mut command, None).expect("started");
        let mut sidecar = launch(&mut command, Some(&lock)).expect("started");
        drop(lock);
        let is_held = || matches!(SessionLock::take_there(&at), Taken::Held);
        assert!(is_held());
        sidecar.kill().await.expect("killed");
        assert!(!is_held(), "the other one has it");
        drop(other);
    }

    // --- fake-executable NDJSON harness (Story 16.4) ------------------------
    //
    // Exercises the real `request_response` spawn → write → id-correlated read →
    // close-stdin → reap round-trip without a signed sidecar: a tiny temp shell
    // script reads the request line and echoes canned NDJSON. This closes the
    // deferred "spawn/stream/reap untested" seam for the request path.

    /// Write a minimal executable shell script to the OS temp dir and return its
    /// path. Removed by [`FakeSidecar`]'s `Drop` even when an assertion fails.
    #[cfg(unix)]
    struct FakeSidecar(std::path::PathBuf);

    #[cfg(unix)]
    impl FakeSidecar {
        fn write(name: &str, body: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let path =
                std::env::temp_dir().join(format!("keeper-rec-fake-{name}-{}", std::process::id()));
            std::fs::write(&path, body).expect("write fake sidecar script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("mark fake sidecar executable");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    #[cfg(unix)]
    impl Drop for FakeSidecar {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A canned, protocol-matching `getCapabilities` response body (id 1).
    #[cfg(unix)]
    const CANNED_CAPABILITIES: &str = r#"{"id":1,"result":{"protocolVersion":1,"macos":"15.5.0","features":{"systemAudio":true,"microphone":false,"camera":false},"permissions":{"screenRecording":"granted","microphone":"notDetermined","camera":"notDetermined"}}}"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn request_response_skips_interleaved_lines_and_reaps() {
        // The script echoes an unsolicited event line and a garbage line BEFORE the
        // id-correlated response — the reader must skip both, return the response,
        // and reap the child cleanly.
        let script = format!(
            "#!/bin/sh\nread line\necho '{{\"event\":\"state\",\"state\":\"preflight\"}}'\necho 'garbage, not json'\necho '{CANNED_CAPABILITIES}'\n"
        );
        let sidecar = FakeSidecar::write("interleaved", &script);
        let line = request_response(sidecar.path(), &capabilities_request(1), 1)
            .await
            .expect("id-correlated response must round-trip");
        assert_eq!(line, CANNED_CAPABILITIES);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn request_response_honors_response_despite_late_nonzero_exit() {
        // A response that arrived is the contract — a late non-zero exit after the
        // answer must NOT mask it (resolves the deferred exit-code-contract entry).
        let script = format!("#!/bin/sh\nread line\necho '{CANNED_CAPABILITIES}'\nexit 3\n");
        let sidecar = FakeSidecar::write("late-exit", &script);
        let line = request_response(sidecar.path(), &capabilities_request(1), 1)
            .await
            .expect("an answered request survives a late non-zero exit");
        assert_eq!(line, CANNED_CAPABILITIES);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn request_response_surfaces_a_silent_clean_exit_as_protocol_fault() {
        // A sidecar that exits 0 without ever answering is a protocol fault, not a
        // success and not a sidecar crash.
        let script = "#!/bin/sh\nread line\nexit 0\n";
        let sidecar = FakeSidecar::write("silent", script);
        let err = request_response(sidecar.path(), &capabilities_request(1), 1)
            .await
            .expect_err("no answer must not resolve Ok");
        assert!(
            matches!(
                err,
                CoreError::Recording(keeper_core::error::RecordingError::Protocol(_))
            ),
            "expected a Protocol fault, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mismatched_protocol_version_resolves_unsupported() {
        // The real `fetch_capabilities` body against a sidecar reporting version 2:
        // the handshake must resolve a clean `Unsupported`, never a crash.
        let mismatched =
            CANNED_CAPABILITIES.replace("\"protocolVersion\":1", "\"protocolVersion\":2");
        let script = format!("#!/bin/sh\nread line\necho '{mismatched}'\n");
        let sidecar = FakeSidecar::write("version-skew", &script);
        let err = fetch_capabilities(sidecar.path(), PREFLIGHT_TIMEOUT)
            .await
            .expect_err("a version skew must be rejected");
        assert!(
            matches!(err, CoreError::Unsupported(_)),
            "expected Unsupported, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn future_version_with_a_changed_shape_still_resolves_unsupported() {
        // A realistic v2 bump also changes the result shape. The handshake must
        // verify the version BEFORE validating the shape, so this surfaces the
        // honest `Unsupported` — NOT an opaque `Protocol` "missing permissions"
        // fault. This is the regression guard for the version-before-shape fix.
        let future = r#"{"id":1,"result":{"protocolVersion":2,"macos":"16.0.0","capabilities":{"totally":"different"}}}"#;
        let script = format!("#!/bin/sh\nread line\necho '{future}'\n");
        let sidecar = FakeSidecar::write("future-shape", &script);
        let err = fetch_capabilities(sidecar.path(), PREFLIGHT_TIMEOUT)
            .await
            .expect_err("a future-version sidecar must be rejected");
        assert!(
            matches!(err, CoreError::Unsupported(_)),
            "a shape-changed future version must be Unsupported, not Protocol; got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_request_screen_recording_round_trips_the_fake_sidecar() {
        // The real `fetch_request_screen_recording` body against a fake sidecar
        // echoing the id-correlated `{granted}` result — both outcomes.
        for (granted, expected) in [("true", true), ("false", false)] {
            let response = format!(r#"{{"id":3,"result":{{"granted":{granted}}}}}"#);
            let script = format!("#!/bin/sh\nread line\necho '{response}'\n");
            let sidecar = FakeSidecar::write(&format!("request-{granted}"), &script);
            let outcome = fetch_request_screen_recording(sidecar.path(), PREFLIGHT_TIMEOUT)
                .await
                .expect("requestScreenRecording must round-trip");
            assert_eq!(outcome, expected);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hung_sidecar_resolves_a_clean_timeout_error_not_a_spinner() {
        // The spinner guard (Story 16.5): a sidecar that reads the request and then
        // wedges (sleeps past the bound) must resolve a clean SidecarFailed within
        // the timeout — never pend forever. `kill_on_drop` reaps the wedged child
        // when the timed-out round-trip future is dropped. A short test-only bound
        // keeps the suite fast; the script sleeps well past it.
        let script = "#!/bin/sh\nread line\nsleep 30\n";
        let bound = std::time::Duration::from_millis(200);

        let sidecar = FakeSidecar::write("hang-capabilities", script);
        let err = fetch_capabilities(sidecar.path(), bound)
            .await
            .expect_err("a hung getCapabilities must time out");
        assert!(
            matches!(
                &err,
                CoreError::Recording(keeper_core::error::RecordingError::SidecarFailed(m))
                    if m.contains("getCapabilities")
            ),
            "expected a timeout SidecarFailed naming getCapabilities, got {err:?}"
        );

        let sidecar = FakeSidecar::write("hang-request", script);
        let err = fetch_request_screen_recording(sidecar.path(), bound)
            .await
            .expect_err("a hung requestScreenRecording must time out");
        assert!(
            matches!(
                &err,
                CoreError::Recording(keeper_core::error::RecordingError::SidecarFailed(m))
                    if m.contains("requestScreenRecording")
            ),
            "expected a timeout SidecarFailed naming requestScreenRecording, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_request_microphone_round_trips_the_fake_sidecar() {
        // Story 19.3: the real `fetch_request_microphone` body against a fake
        // sidecar echoing the id-correlated `{status}` result — every tri-state.
        for status in ["granted", "denied", "notDetermined"] {
            let response = format!(r#"{{"id":6,"result":{{"status":"{status}"}}}}"#);
            let script = format!("#!/bin/sh\nread line\necho '{response}'\n");
            let sidecar = FakeSidecar::write(&format!("request-mic-{status}"), &script);
            let outcome = fetch_request_microphone(sidecar.path(), PREFLIGHT_TIMEOUT)
                .await
                .expect("requestMicrophone must round-trip");
            let expected = match status {
                "granted" => TccPermission::Granted,
                "denied" => TccPermission::Denied,
                _ => TccPermission::NotDetermined,
            };
            assert_eq!(outcome, expected);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hung_request_microphone_resolves_a_clean_timeout_error() {
        // Story 19.3: even with the generous human-scale prompt bound in
        // production, a wedged sidecar must resolve a clean SidecarFailed —
        // exercised here with a short test-only bound.
        let script = "#!/bin/sh\nread line\nsleep 30\n";
        let bound = std::time::Duration::from_millis(200);
        let sidecar = FakeSidecar::write("hang-mic", script);
        let err = fetch_request_microphone(sidecar.path(), bound)
            .await
            .expect_err("a hung requestMicrophone must time out");
        assert!(
            matches!(
                &err,
                CoreError::Recording(keeper_core::error::RecordingError::SidecarFailed(m))
                    if m.contains("requestMicrophone")
            ),
            "expected a timeout SidecarFailed naming requestMicrophone, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_request_camera_round_trips_the_fake_sidecar() {
        // Story 20.1: the real `fetch_request_camera` body against a fake
        // sidecar echoing the id-correlated `{status}` result — every
        // tri-state (the requestMicrophone harness, id 7).
        for status in ["granted", "denied", "notDetermined"] {
            let response = format!(r#"{{"id":7,"result":{{"status":"{status}"}}}}"#);
            let script = format!("#!/bin/sh\nread line\necho '{response}'\n");
            let sidecar = FakeSidecar::write(&format!("request-camera-{status}"), &script);
            let outcome = fetch_request_camera(sidecar.path(), PREFLIGHT_TIMEOUT)
                .await
                .expect("requestCamera must round-trip");
            let expected = match status {
                "granted" => TccPermission::Granted,
                "denied" => TccPermission::Denied,
                _ => TccPermission::NotDetermined,
            };
            assert_eq!(outcome, expected);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hung_request_camera_resolves_a_clean_timeout_error() {
        // Story 20.1: even with the generous human-scale prompt bound in
        // production, a wedged sidecar must resolve a clean SidecarFailed —
        // exercised here with a short test-only bound.
        let script = "#!/bin/sh\nread line\nsleep 30\n";
        let bound = std::time::Duration::from_millis(200);
        let sidecar = FakeSidecar::write("hang-camera", script);
        let err = fetch_request_camera(sidecar.path(), bound)
            .await
            .expect_err("a hung requestCamera must time out");
        assert!(
            matches!(
                &err,
                CoreError::Recording(keeper_core::error::RecordingError::SidecarFailed(m))
                    if m.contains("requestCamera")
            ),
            "expected a timeout SidecarFailed naming requestCamera, got {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fetch_sources_round_trips_the_fake_sidecar() {
        // Story 19.1: the sources round-trip now carries real applications
        // (name/pid/bundleId + an optional icon data-URI), no longer an empty
        // list — the fake sidecar echoes a canned display + application.
        let response = r#"{"id":2,"result":{"displays":[{"id":1,"width":1920,"height":1080,"isMain":true}],"applications":[{"bundleId":"com.apple.Safari","name":"Safari","pid":501,"icon":"data:image/png;base64,iVBORw0KGgo="}],"microphones":[],"cameras":[]}}"#;
        let script = format!("#!/bin/sh\nread line\necho '{response}'\n");
        let sidecar = FakeSidecar::write("sources", &script);
        let vm = fetch_sources(sidecar.path(), PREFLIGHT_TIMEOUT)
            .await
            .expect("listSources must round-trip");
        assert_eq!(vm.displays.len(), 1);
        assert_eq!(vm.displays[0].width, 1920);
        assert_eq!(vm.applications.len(), 1);
        assert_eq!(vm.applications[0].bundle_id, "com.apple.Safari");
        assert_eq!(vm.applications[0].pid, 501);
        assert!(vm.applications[0].icon.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hung_list_sources_resolves_a_clean_timeout_error_not_a_spinner() {
        // Story 19.1: `listSources` enumeration is async on the sidecar
        // (SCShareableContent), so a wedged sidecar must resolve a clean
        // SidecarFailed within the bound rather than hanging the picker poll.
        let script = "#!/bin/sh\nread line\nsleep 30\n";
        let bound = std::time::Duration::from_millis(200);
        let sidecar = FakeSidecar::write("hang-sources", script);
        let err = fetch_sources(sidecar.path(), bound)
            .await
            .expect_err("a hung listSources must time out");
        assert!(
            matches!(
                &err,
                CoreError::Recording(keeper_core::error::RecordingError::SidecarFailed(m))
                    if m.contains("listSources")
            ),
            "expected a timeout SidecarFailed naming listSources, got {err:?}"
        );
    }
}
