// SPDX-License-Identifier: Apache-2.0
//
// The full-screen + system-audio capture engine (Story 16.6 → 17.1, FR-68,
// FR-69, FR-71, AD-37).
//
// One `SCStream` over an `SCContentFilter` for a whole display, with
// `capturesAudio` + `excludeCurrentProcessAudio` (keeper's own notification
// sounds are absent from the recording), feeding a **rotating chain of
// `AVAssetWriter`s** (dual-writer gapless rotation, Story 17.1). Each segment
// is a fragmented MP4 (H.264 video + an optional AAC system-audio track + an
// optional, separate AAC microphone track — Story 19.3, never premixed; ~4 s
// fragments via `movieFragmentInterval`) so a mid-session kill loses at most
// the last fragment; a clean `finishWriting` finalizes each segment's `moov`
// into an ordinary playable `.mov`.
//
// The optional webcam (Story 20.1, FR-70) is a SECOND, separate file per
// segment — `camera-####.mov` from a dedicated AVCaptureSession + video-only
// AVAssetWriter, host-clock anchored and cut at the screen's rotation
// boundaries (screen is the rotation master; the camera never runs its own
// RotationPolicy), never a track inside `screen-####`, never composited.
// Camera loss mid-recording is non-fatal: a sticky `cameraLost` warning, an
// early camera-file finalize, and the screen keeps rolling.
//
// Rotation (Story 17.1): when the current segment's **observed on-disk** size
// reaches the byte budget — or the duration-cap fallback fires first — the
// engine starts the next writer at the current complete frame's PTS, hands
// that frame and everything after it to the new writer, and finalizes the
// retired writer asynchronously. The `SCStream` itself is never touched: one
// capture source, PTS host-clock-anchored and continuous across the cut, no
// dropped frame or audio. Each closed segment is announced as
// `segmentClosed{index,path,bytes,track:"screen",ptsStart,ptsEnd}` bracketed by
// `state:"rotating"` / `state:"recording"`; the FINAL segment on a clean stop
// is closed by `finalized` instead (a `segmentClosed` while the host is
// Stopping would be an illegal host transition), so its PTS bounds are not
// reported — an accepted Story 17.4 limitation (the NFR-22 CI gate runs on
// generated fixtures that carry complete bounds).
//
// `.partial` while writing, final on close (Story 41.3, FR-133, AD-69): every
// writer's output file is `<name>.<ext>.partial`, renamed onto `<name>.<ext>`
// with an atomic same-directory `rename(2)` the instant `finishWriting`
// returns — before a single line mentions the segment, so `segmentClosed.path`
// and every `recording` path are the FINAL name and nothing downstream ever
// learns the temporary one. That one suffix is what keeps a growing segment
// out of sync's commit path (`keeper-sync` excludes `*.partial` at tier 0)
// without teaching the sync engine anything about recording. A rename that
// fails is a non-fatal `warning{code:"segmentUnpublished"}`: the bytes stay on
// disk under the temporary name for startup recovery to finalise or discard,
// the segment is simply not announced, and capture keeps rolling.
//
// `ptsStart`/`ptsEnd` (Story 17.4, NFR-22, coordinator-authorized 17.1
// amendment) are the retiring segment's first/last appended video sample's
// PTS in **original capture-clock seconds** — recorded HERE, before
// `startSession(atSourceTime:)` rebases the file's own timeline to 0. Once
// muxed, a gapless and a gapped session read back bit-identically from the
// files; the host clock is the only place the boundary truth exists, so the
// manifest persists it and the concat gate asserts against it.
//
// Threading: every SCStream sample callback (both `.screen` and `.audio`) is
// delivered on the single serial `mediaQueue`, which also runs the rotation
// and finalize paths — writer state is queue-confined, no locks. Progress is
// reported as NDJSON event lines on stdout (the Story 16.2 contract):
// `{"event":"state","state":"preflight"|"recording"|"rotating"|"stopping"|"finalized"}`,
// `{"event":"segmentClosed",…}`, the non-fatal
// `{"event":"warning","code":…,"message":…}` (Story 19.4 — mic loss never
// aborts the session), what became of a silent microphone's
// (`warningChanged` with `quiet`, `warningEnded`, `silentSoFar` with `seconds`;
// MicSilence.swift),
// and `{"event":"error","message":"…"}` — the host's
// parser drops unknown extras, so event lines may carry a `path`.

import AVFoundation
import CoreGraphics
import CoreMedia
import Foundation
import ScreenCaptureKit

/// Normalize the capture scale to the legal set {100, 75, 50} (Story 21.2) —
/// identical rule to the host registry, applied again defensively.
func normalizeScalePercent(_ percent: Int) -> Int {
    switch percent {
    case 75: return 75
    case 50: return 50
    case 25: return 25
    default: return 100
    }
}

/// Normalize the codec to {"h264", "hevc"} (Story 21.1) — identical rule to
/// the host registry, applied again defensively.
func normalizeCodec(_ codec: String) -> String {
    codec == "hevc" ? "hevc" : "h264"
}

/// A capture failure with a human-readable, non-secret message.
struct CaptureError: Error, CustomStringConvertible {
    let message: String
    init(_ message: String) { self.message = message }
    var description: String { message }
}

/// One segment's writer stack: the `AVAssetWriter`, its inputs, the file it
/// writes, and its 0-based session index. Created by
/// `CaptureEngine.makeSegmentWriter` and touched only on `mediaQueue` after
/// capture is live.
private final class SegmentWriter {
    let writer: AVAssetWriter
    /// `nil` for an audio-only session's writers (Story 21.3).
    let videoInput: AVAssetWriterInput?
    let audioInput: AVAssetWriterInput?
    /// The microphone's own AAC track (Story 19.3, AD-36) — a second, unmixed
    /// audio input beside the system-audio one, present only when the mic
    /// source is enabled. Rebuilt per segment like every other input, so the
    /// mic track survives rotation exactly like the system-audio track.
    let micInput: AVAssetWriterInput?
    /// The path the segment will carry once it is closed — the ONLY path
    /// anything outside this process ever learns (Story 41.3): it is what
    /// `segmentClosed` and `recording` report, and what the next segment's
    /// name is derived from.
    let path: String
    /// The path the writer actually writes to: [`path`] plus the `.partial`
    /// suffix. Renamed onto `path` the instant `finishWriting` returns, so a
    /// growing segment is never a name sync can see.
    let writePath: String
    let index: Int

    init(
        writer: AVAssetWriter, videoInput: AVAssetWriterInput?,
        audioInput: AVAssetWriterInput?, micInput: AVAssetWriterInput?, path: String, index: Int
    ) {
        self.writer = writer
        self.videoInput = videoInput
        self.audioInput = audioInput
        self.micInput = micInput
        self.path = path
        self.writePath = partialSegmentPath(for: path)
        self.index = index
    }
}

/// The single capture session this process can run (one session per sidecar
/// spawn — AD-34; the host spawns a fresh `keeper-rec` per recording).
final class CaptureEngine: NSObject, SCStreamDelegate, SCStreamOutput,
    AVCaptureAudioDataOutputSampleBufferDelegate, AVCaptureVideoDataOutputSampleBufferDelegate
{
    /// The one serial queue owning all writer state: SCStream delivers both
    /// output types here, and rotation/stop/finalize run here too.
    private let mediaQueue = DispatchQueue(label: "dev.tgorka.keeper-rec.media")

    private var stream: SCStream?
    /// The writer currently receiving samples (segment N). Swapped on rotation.
    private var current: SegmentWriter?
    /// The pure rotation trigger (byte budget + duration cap), fixed at start.
    private var policy = RotationPolicy(
        segmentMB: RotationPolicy.defaultSegmentMB,
        maxSegmentSeconds: RotationPolicy.defaultMaxSegmentSeconds)
    /// Balanced around every writer's `finishWriting`; the clean-stop path
    /// waits on it so `exit` never abandons a segment mid-`moov`.
    private let finalizeGroup = DispatchGroup()

    // Writer-construction inputs, seeded once in `beginCapture` and reused for
    // every rotation target (same display, same tracks, every segment).
    private var pixelWidth = 2
    private var pixelHeight = 2
    /// Video codec for every writer this session (Story 21.1): "hevc" or the
    /// "h264" default — normalized in main.swift before start.
    private var codec = "h264"
    private var wantsAudio = false
    /// Whether the mic source is enabled (Story 19.3) — every segment writer
    /// then carries the second, unmixed mic AAC track.
    private var wantsMic = false
    /// The macOS 13–14 microphone path (Story 19.3, AD-36): an audio-only
    /// AVCaptureSession feeding the same per-segment `micInput` the 15+
    /// in-stream `.microphone` output would — one writer, user-invisible OS
    /// split. `nil` on macOS 15+ (the SCStream carries the mic) and while the
    /// mic is off. Also stood up on 15+ as the mic-loss *fallback* feed
    /// (Story 19.4) — see `attemptMicFallback`.
    private var micSession: AVCaptureSession?
    /// Best-effort uniqueID of the device actually feeding the mic track
    /// (Story 19.4): the picked device, else a snapshot of the system default
    /// input at start (re-snapshotted when a fallback attaches). Feeds
    /// `MicHealth.decide` so an unrelated device's removal never raises a
    /// false warning.
    private var activeMicDeviceId: String?
    /// Set on `mediaQueue` when the mic is lost (Story 19.4) — the
    /// silence-fill gate. Cleared when a real mic sample flows again (the
    /// fallback device came up).
    private var micLost = false
    /// The repeating silence-fill timer on `mediaQueue` (Story 19.4), armed on
    /// the first loss and cancelled at stop.
    private var silenceTimer: DispatchSourceTimer?
    /// The last complete SCK video frame, retained for the idle heartbeat
    /// (Story 20.5 soak fix) — re-appended with a fresh PTS when the screen
    /// goes static and SCK stops delivering.
    private var lastVideoFrame: CMSampleBuffer?
    /// Host uptime of the last video append (real or heartbeat), on `mediaQueue`.
    private var lastVideoAppendUptime: Double = 0
    /// PTS of the last video append (real or heartbeat), on `mediaQueue`.
    private var lastVideoPTS = CMTime.invalid
    /// The 1 s idle-heartbeat timer on `mediaQueue` (Story 20.5 soak fix).
    private var heartbeatTimer: DispatchSourceTimer?
    /// The mic track's written tail — the next acceptable mic PTS (Story
    /// 19.4). Real samples and silence-fill both advance it; `appendMicSample`
    /// trims any sample landing below it (a late buffer from a dying device, a
    /// fallback overlapping an already-silence-filled span) so the track's
    /// timeline never rewinds.
    private var micPTSLowerBound = CMTime.invalid
    /// Cached LPCM format description for generated silence buffers (Story 19.4).
    private var silenceFormatDescription: CMFormatDescription?
    /// Device-removal / runtime-error observer tokens (Story 19.4), removed at
    /// stop so no late signal fires into a winding-down engine.
    private var micObservers: [NSObjectProtocol] = []
    /// The current mic `AVCaptureSession`'s runtime-error observer (Story 19.4),
    /// kept apart from `micObservers` so a fallback that re-arms the session
    /// REPLACES it rather than accumulating one observer per fallback (which
    /// would fire `handleMicLost` N times for a single later error). Removed at
    /// stop with the rest.
    private var micSessionRuntimeObserver: NSObjectProtocol?
    /// The display name of the device feeding the mic track, when known —
    /// for the `keeper.log` lines and the silence warning, never for logic
    /// (that is `activeMicDeviceId`'s job).
    private var activeMicDeviceName: String?
    /// Whether the macOS 15+ in-stream `.microphone` output is the live mic
    /// producer. Cleared the moment a fallback takes over: from then on the
    /// stream's mic samples are dropped, so a stream that comes back to life
    /// can never interleave a second device into the one track.
    private var micRidesStream = false
    /// Host uptime of the last sample ANY mic producer delivered, on
    /// `mediaQueue` — the watchdog's input. Counted on arrival, before any
    /// writer gate, because it measures the producer, not the writer.
    private var lastMicSampleUptime: Double = 0
    /// The repeating mic watchdog on `mediaQueue`, armed once the capture is
    /// live and cancelled at stop. It exists because a ScreenCaptureKit
    /// microphone bound to a device that vanishes stops delivering without a
    /// word (measured on macOS 27: no stream error, no disconnect
    /// notification reaching this process) — the only signal is the silence.
    private var micWatchdogTimer: DispatchSourceTimer?
    /// Whether the microphone sends sound or only zeros, and what of it was said
    /// (on `mediaQueue`).
    private var micSilence = MicSilence()
    /// Whether the device feeding the mic track is the laptop's own microphone:
    /// a closed lid switches that one off.
    private var activeMicIsLaptopsOwn = false
    /// Whether the host was told `recording` (on `mediaQueue`). It rejects a warning
    /// that comes before, and the alarm would wait two minutes to say it again.
    private var isAnnounced = false
    /// Host uptime of the last buffer of the computer's sound that was not all
    /// zeros, on `mediaQueue`; `nil` while there was none.
    private var lastComputerSoundUptime: Double?
    /// The sound of the alarm, played by this process so that it stays out of
    /// the recording.
    private let alarmSound = AlarmSound()

    // MARK: - Acoustic echo cancellation (Story 22.7)

    /// The `'vpio'` echo-cancelling microphone producer (Story 22.7), or `nil`
    /// while echo cancellation is off/unavailable. A THIRD mic source behind
    /// the same `micEnabled` branch: when it runs, the mic does NOT ride the
    /// SCStream at all and every sample reaches the writers through the one
    /// `appendMicSample` seam exactly as before.
    private var voiceProcessingMic: VoiceProcessingMic?
    /// Whether the voice-processing producer is the live mic source. Decided
    /// at capture start and only ever cleared (a failed fallback restart), so
    /// the SCStream mic leg can never be attached behind its back.
    private var echoCancellationActive = false
    /// The mic AAC track's channel count for BOTH writers (screen + camera),
    /// decided ONCE at capture start: 1 while echo cancellation is active (the
    /// canceller is a mono, voice-band processor), else the historical 2.
    /// Never re-decided — a mid-session fallback that changed it would hand
    /// the rotation a segment whose mic track has a different channel count
    /// than its predecessor.
    private var micTrackChannels = 2
    /// Set on `mediaQueue` once the one-per-session `echoReferenceStale`
    /// warning has been emitted (the default output device changed and the
    /// unit is deliberately NOT re-initialized).
    private var echoReferenceStaleWarned = false

    // MARK: - Webcam state (Story 20.1, FR-70, AD-37)

    /// Whether the camera source is enabled (Story 20.1) — the session then
    /// writes a SECOND, separate `camera-####.mov` file per segment from a
    /// dedicated video-only writer, host-clock anchored and cut at the
    /// screen's rotation boundaries. Never a track inside `screen-####`.
    private var wantsCamera = false
    /// The camera `AVCaptureSession` (Story 20.1): an `AVCaptureVideoDataOutput`
    /// delivering on the same serial `mediaQueue` as every other sample —
    /// writer state stays queue-confined, no locks. `nil` while the camera is
    /// off or after a loss finalized the camera file early.
    private var cameraSession: AVCaptureSession?
    /// The camera writer currently receiving samples (video-only; the
    /// `SegmentWriter` audio/mic inputs stay nil). Swapped in lockstep with
    /// the SCREEN rotation — the camera never runs its own RotationPolicy.
    private var currentCamera: SegmentWriter?
    /// Set on `mediaQueue` once the camera writer session has been anchored
    /// at its first host-clock sample PTS (`startSession(atSourceTime:)`).
    private var cameraSessionStarted = false
    /// Set on `mediaQueue` when the camera is lost (Story 20.1) — terminal
    /// for the session's camera leg: the current `camera-####.mov` finalizes
    /// early and no later segment carries a camera file (no black-fill, no
    /// fallback re-feed — the intent contract).
    private var cameraLost = false
    /// Best-effort uniqueID of the device feeding the camera file — feeds
    /// `CameraHealth.decide` so an unrelated device's removal never raises a
    /// false warning.
    private var activeCameraDeviceId: String?
    /// The camera's native pixel size (from the resolved device's active
    /// format), seeding every camera segment writer.
    private var cameraPixelWidth = 2
    private var cameraPixelHeight = 2
    /// The current camera segment's reported PTS bounds in original
    /// capture-clock seconds — `ptsStart`/`ptsEnd` on the camera
    /// `segmentClosed`, paired by index against the screen segment's bounds
    /// (the NFR-22 alignment gate). `ptsStart` is the SHARED screen
    /// anchor/boundary PTS, recorded when the camera segment is anchored —
    /// BEFORE any camera frame arrives — so a camera warming up seconds after
    /// the screen (or lagging a rotation cut) never shifts the reported
    /// boundary. `ptsEnd` is the last REAL appended camera frame.
    private var cameraSegmentFirstVideoPTS: Double?
    private var cameraSegmentLastVideoPTS: Double?
    /// Whether the current camera segment has received a REAL appended frame
    /// (the screen's `segmentHasVideo` twin). Deliberately distinct from
    /// `cameraSegmentFirstVideoPTS`, which is set at anchor time before any
    /// frame — the empty-vs-nonempty decision must never confuse "anchored"
    /// with "has content": a zero-frame camera file is dropped, never
    /// finalized (the concat reader throws `noVideoFrames` on it).
    private var cameraSegmentHasVideo = false
    /// Camera device-removal observer tokens, removed at stop so no late
    /// signal fires into a winding-down engine.
    private var cameraObservers: [NSObjectProtocol] = []
    /// The camera `AVCaptureSession`'s runtime-error observer (kept apart so
    /// removal at stop is cheap and final, the mic precedent).
    private var cameraSessionRuntimeObserver: NSObjectProtocol?
    /// The session folder (with trailing slash) derived from the host-supplied
    /// screen path — `camera-####.mov` basenames ride beside it.
    private var sessionDirectory = ""

    /// Set on `mediaQueue` when the writer session has been anchored at the
    /// first complete video frame's PTS.
    private var sessionStarted = false
    /// Set on `mediaQueue` when a stop began — later samples are dropped.
    private var stopping = false
    /// Set by `stop()` on the MAIN thread the first time the host asks. The host
    /// asks twice on an ordinary clean shutdown — the `stop` request, then EOF
    /// when it closes our stdin — and a second teardown would finalize a writer
    /// whose first finalize is still in flight.
    private var stopRequested = false
    /// PTS of the current segment's anchor frame — the elapsed-time base for
    /// the duration-cap fallback. Host-clock timeline, shared by all segments.
    private var segmentStartPTS = CMTime.invalid
    /// The SESSION's anchor PTS — the first complete screen frame, set once
    /// when `sessionStarted` flips true and never overwritten (unlike
    /// `segmentStartPTS`, which every rotation rebases). The camera's
    /// segment-0 `ptsStart` reports THIS shared boundary even when the camera
    /// warms up seconds later (NFR-22 same-index alignment).
    private var sessionAnchorPTS: CMTime?
    /// Whether the current segment has received a video frame yet (feeds the
    /// policy's `isFirstFrameOfSegment` guard — never rotate a just-opened
    /// segment, even under a tiny budget).
    private var segmentHasVideo = false
    /// The current segment's FIRST appended video sample's PTS in original
    /// capture-clock seconds (Story 17.4, NFR-22) — captured before the writer
    /// rebases the file timeline to 0. `nil` until the segment's first video
    /// frame is appended; reported as `ptsStart` on the retiring segment's
    /// `segmentClosed`.
    private var segmentFirstVideoPTS: Double?
    /// The current segment's LAST appended video sample's PTS in original
    /// capture-clock seconds — updated on every appended video frame; reported
    /// as `ptsEnd` on the retiring segment's `segmentClosed`.
    private var segmentLastVideoPTS: Double?
    /// True from cut-begin until the retired writer's finalize completion has
    /// emitted its `segmentClosed` + `recording` pair. No overlapping
    /// rotations, so the host always sees rotating → segmentClosed → recording
    /// strictly in order (anything else would be an illegal host transition).
    private var rotationInFlight = false

    /// Whether `start` was called (main-thread only; gates the EOF-as-stop path).
    private(set) var isActive = false

    /// Audio-only session (Story 21.3): no SCStream video output, no video
    /// track — `audio-####.m4a` segments carry system audio and/or the mic.
    private var audioOnly = false

    /// Begin capturing to `path` (Story 17.1). The video target is one of
    /// (Story 19.1): a specific `applicationPid` (app-scoped, exclusionary — only
    /// that app's windows land in the file), a specific `displayId`, or the main
    /// display (`applicationPid == nil && displayId == nil`). `micEnabled`
    /// (Story 19.3) adds the microphone as its own, unmixed AAC track
    /// (`micDeviceId` nil = the system default input). `cameraEnabled`
    /// (Story 20.1) adds the webcam as its own separate `camera-####.mov`
    /// file per segment (`cameraDeviceId` nil = the system default camera;
    /// a vanished picked id falls back to the default, never an abort).
    /// Rotating segments per `segmentMB` / `maxSegmentSeconds`. `fps`
    /// (Story 19.5) selects the capture frame rate, normalized to {10, 15, 30, 60}
    /// before it reaches the stream configuration. Emits `preflight`
    /// immediately, then `recording` (with the path) once frames are flowing,
    /// or a single honest `error` line on any failure — including a vanished
    /// application pid. `echoCancellation` (Story 22.7) asks for the mic to be
    /// produced by the `'vpio'` voice-processing unit instead of the SCStream —
    /// on by default, and degrading to this same path with a `warning` whenever
    /// the unit cannot run.
    func start(
        path: String, displayId: UInt32?, applicationPid: Int32?, applicationBundleId: String?,
        systemAudio: Bool, micEnabled: Bool, micDeviceId: String?, echoCancellation: Bool,
        cameraEnabled: Bool, cameraDeviceId: String?,
        segmentMB: Int, maxSegmentSeconds: Int, fps: Int,
        codec: String, scalePercent: Int, audioOnly: Bool
    ) {
        isActive = true
        self.codec = codec
        self.audioOnly = audioOnly
        policy = RotationPolicy(segmentMB: segmentMB, maxSegmentSeconds: maxSegmentSeconds)
        emitEvent(["event": "state", "state": "preflight"])
        Task {
            do {
                // Story 21.3: an audio-only session with NO system audio needs
                // no SCStream at all — the mic AVCapture path alone drives the
                // writer, so the Screen Recording TCC is never demanded.
                if audioOnly && !systemAudio {
                    guard micEnabled else {
                        throw CaptureError(
                            "an audio-only session needs system audio or the microphone")
                    }
                    try self.beginAudioOnlyMicSession(
                        path: path, micDeviceId: micDeviceId,
                        echoCancellation: echoCancellation)
                    return
                }
                // Shareable-content enumeration is the real TCC/SCK gate: an
                // ungranted or (macOS 15+) ad-hoc-rejected process fails HERE,
                // which surfaces as the honest error event below (Cap #1722).
                let content = try await SCShareableContent.excludingDesktopWindows(
                    false, onScreenWindowsOnly: false)

                // Story 19.1: an application target is captured app-scoped. The
                // pid is re-resolved against LIVE shareable content — a pid that
                // vanished between the picker's last poll and Start is absent
                // here and fails cleanly (honest `error` → host `Failed`), never
                // a hung recording.
                if let wantedPid = applicationPid {
                    // Re-resolve against LIVE shareable content, matching BOTH
                    // pid and (when provided) bundle id — the OS recycles a pid to
                    // a different app within seconds, so pid alone could capture
                    // the wrong app. A vanished or rebound pid is absent here and
                    // fails cleanly (honest `error` → host `Failed`).
                    guard
                        let app = content.applications.first(where: {
                            $0.processID == wantedPid
                                && (applicationBundleId == nil
                                    || $0.bundleIdentifier == applicationBundleId)
                        })
                    else {
                        throw CaptureError(
                            "the selected application is no longer running")
                    }
                    // App-scoped capture lives on a display: anchor to the display
                    // hosting the app's frontmost on-screen window (falling back to
                    // the main display, then any). An app with NO on-screen window
                    // would yield an empty (black) filter, so fail honestly instead
                    // of recording nothing.
                    let appWindows = content.windows.filter {
                        $0.owningApplication?.processID == wantedPid && $0.isOnScreen
                    }
                    guard let anchor = appWindows.first else {
                        throw CaptureError(
                            "the selected application has no on-screen window to record")
                    }
                    let center = CGPoint(x: anchor.frame.midX, y: anchor.frame.midY)
                    guard
                        let display = content.displays.first(where: {
                            $0.frame.contains(center)
                        })
                            ?? content.displays.first(where: {
                                CGDisplayIsMain($0.displayID) != 0
                            })
                            ?? content.displays.first
                    else {
                        throw CaptureError("no recordable display found")
                    }
                    try self.beginCapture(
                        display: display, application: app, path: path,
                        systemAudio: systemAudio, micEnabled: micEnabled,
                        micDeviceId: micDeviceId, echoCancellation: echoCancellation,
                        cameraEnabled: cameraEnabled,
                        cameraDeviceId: cameraDeviceId, fps: fps,
                        scalePercent: scalePercent)
                    return
                }

                let display: SCDisplay
                if let wanted = displayId {
                    guard let match = content.displays.first(where: { $0.displayID == wanted })
                    else {
                        throw CaptureError("display \(wanted) is not recordable")
                    }
                    display = match
                } else if let main = content.displays.first(where: {
                    CGDisplayIsMain($0.displayID) != 0
                }) ?? content.displays.first {
                    display = main
                } else {
                    throw CaptureError("no recordable display found")
                }
                try self.beginCapture(
                    display: display, application: nil, path: path, systemAudio: systemAudio,
                    micEnabled: micEnabled, micDeviceId: micDeviceId,
                    echoCancellation: echoCancellation,
                    cameraEnabled: cameraEnabled, cameraDeviceId: cameraDeviceId, fps: fps,
                    scalePercent: scalePercent)
            } catch {
                emitEvent([
                    "event": "error",
                    "message": "capture start failed: \(String(describing: error))",
                ])
                exit(0)
            }
        }
    }

    /// Build segment 0's writer + the stream and start capturing. Runs on the
    /// Task executor; writer state it seeds is only touched again on
    /// `mediaQueue`. When `application` is non-nil the filter is app-scoped
    /// (Story 19.1) — only that application's windows land in the file; keeper,
    /// other apps, and notification banners are absent because they are not the
    /// target app. When nil the whole display is captured (the 16.6 path).
    /// `micEnabled` (Story 19.3, AD-36) adds the second, unmixed mic AAC track:
    /// in-stream `captureMicrophone` + the `.microphone` output on macOS 15+, a
    /// parallel audio-only `AVCaptureSession` on 13–14 — same writer either way,
    /// invisible to the user and to the capability flag. `cameraEnabled`
    /// (Story 20.1, FR-70) stands up the SEPARATE camera leg: a dedicated
    /// `AVCaptureSession` + video-only writer producing `camera-####.mov`
    /// beside each screen segment — never a track inside `screen-####`, never
    /// composited (no PiP/self-view).
    /// The shared video-track output settings (Story 21.1): H.264 (High
    /// auto-level, maximum compatibility) or HEVC (VideoToolbox hardware
    /// encode on Apple Silicon; the OS picks the encoder — no software
    /// fallback knob). Same average-bit-rate budget either way — HEVC then
    /// simply lands markedly smaller/cleaner.
    private func videoOutputSettings(width: Int, height: Int, bitRate: Int = 10_000_000)
        -> [String: Any]
    {
        var compression: [String: Any] = [
            AVVideoAverageBitRateKey: bitRate,
            AVVideoExpectedSourceFrameRateKey: 30,
        ]
        let codecType: AVVideoCodecType
        if codec == "hevc" {
            codecType = .hevc
        } else {
            codecType = .h264
            compression[AVVideoProfileLevelKey] = AVVideoProfileLevelH264HighAutoLevel
        }
        return [
            AVVideoCodecKey: codecType,
            AVVideoWidthKey: width,
            AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: compression,
        ]
    }

    private func beginCapture(
        display: SCDisplay, application: SCRunningApplication?, path: String, systemAudio: Bool,
        micEnabled: Bool, micDeviceId: String?, echoCancellation: Bool,
        cameraEnabled: Bool, cameraDeviceId: String?,
        fps: Int, scalePercent: Int
    ) throws {
        // Capture at the display's true pixel size (SCDisplay reports points),
        // scaled by the normalized capture scale (Story 21.2) and rounded DOWN
        // to even pixels — hardware encoders reject odd dimensions.
        let scale = normalizeScalePercent(scalePercent)
        pixelWidth = max(2, CGDisplayPixelsWide(display.displayID) * scale / 100) & ~1
        pixelHeight = max(2, CGDisplayPixelsHigh(display.displayID) * scale / 100) & ~1
        wantsAudio = systemAudio
        // Seed BEFORE `makeSegmentWriter` — segment 0's writer must already
        // carry the mic input when the mic source is enabled.
        wantsMic = micEnabled
        if micEnabled {
            // Story 19.4: best-effort snapshot of the device that will feed
            // the mic track — the picked device, else the current system
            // default input (whose concrete id the in-stream 15+ path never
            // reports). `nil` (no default input either) stays conservative:
            // any audio removal then warns rather than silently gapping.
            noteMicDevice(uid: micDeviceId ?? AVCaptureDevice.default(for: .audio)?.uniqueID)
            installMicDisconnectObserver()
            // Story 22.7: the echo-cancelling producer is stood up BEFORE the
            // first writer, because whether it runs decides the mic track's
            // channel count for every segment of this session.
            echoCancellationActive = startVoiceProcessingMic(
                requested: echoCancellation, deviceId: micDeviceId)
        }
        micTrackChannels = echoCancellationActive ? 1 : 2

        let first = try makeSegmentWriter(path: path, index: 0)

        // Story 19.1: an application target is exclusionary — `including:[app]`
        // keeps only that app's windows in the file. The display-only branch
        // (16.6) is unchanged. `excludesCurrentProcessAudio` (set below when
        // `systemAudio`) keeps keeper's own sounds out either way. Story 19.2:
        // per-app/per-display audio scoping is active via this same shared
        // filter + `excludesCurrentProcessAudio` — no separate audio filter
        // exists; the toggle only decides whether the audio track is added.
        let filter: SCContentFilter
        if let application {
            filter = SCContentFilter(
                display: display, including: [application], exceptingWindows: [])
        } else {
            filter = SCContentFilter(display: display, excludingWindows: [])
        }
        let config = SCStreamConfiguration()
        config.width = pixelWidth
        config.height = pixelHeight
        // Story 19.5: the selected frame rate, re-normalized defensively to
        // {10, 15, 30, 60} so a bad wire value can never yield a degenerate timescale.
        config.minimumFrameInterval = CMTime(value: 1, timescale: Int32(normalizeFps(fps)))
        config.showsCursor = true
        config.queueDepth = 8
        config.pixelFormat = kCVPixelFormatType_32BGRA
        if systemAudio {
            // System-audio capture with keeper's own sounds excluded (FR-69).
            config.capturesAudio = true
            config.excludesCurrentProcessAudio = true
            config.sampleRate = 48_000
            config.channelCount = 2
        }
        // Story 22.7: with echo cancellation live the mic must NOT also ride
        // the SCStream — the `'vpio'` unit owns the input device and is this
        // session's only mic producer. A second in-stream mic leg would double
        // the track and defeat the canceller.
        if micEnabled && !echoCancellationActive {
            if #available(macOS 15.0, *) {
                // Story 19.3 (AD-36): on macOS 15+ the mic rides the SAME
                // SCStream — `.microphone` samples arrive through the one
                // capture source, keeping the timeline shared with video and
                // system audio. A picked device is addressed by its uniqueID;
                // absent, the OS uses the system default input.
                config.captureMicrophone = true
                if let micDeviceId {
                    config.microphoneCaptureDeviceID = micDeviceId
                }
            }
        }

        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        // Story 21.3: an audio-only session NEVER attaches the `.screen`
        // output — SCStream runs audio-only over the same filter, no video
        // samples, no video encode, no video track in the file.
        if !audioOnly {
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: mediaQueue)
        }
        if systemAudio {
            try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: mediaQueue)
        }
        if micEnabled && !echoCancellationActive {
            if #available(macOS 15.0, *) {
                // The `.microphone` output delivers on the same serial
                // `mediaQueue` as every other sample — writer state stays
                // queue-confined, no locks.
                try stream.addStreamOutput(self, type: .microphone, sampleHandlerQueue: mediaQueue)
                micRidesStream = true
            } else {
                // macOS 13–14 (AD-36): no in-stream mic — stand up the parallel
                // audio-only AVCaptureSession feeding the same per-segment
                // `micInput`. User-invisible: same writer, same second track.
                try startMicCaptureSession(deviceId: micDeviceId)
            }
        }
        if micEnabled {
            logMicStart(picked: micDeviceId != nil)
        }

        // Story 20.1 (FR-70): the separate camera leg — a dedicated
        // AVCaptureSession + video-only writer producing `camera-0000.mov`
        // beside the host-supplied screen basename. Seeded here so segment 0's
        // camera writer exists before the first sample can arrive.
        wantsCamera = cameraEnabled
        if cameraEnabled {
            try setupCamera(deviceId: cameraDeviceId, screenPath: path)
        }

        self.current = first
        self.stream = stream

        stream.startCapture { error in
            if let error {
                emitEvent([
                    "event": "error",
                    "message": "capture start failed: \(String(describing: error))",
                ])
                exit(0)
            }
            // Capture is live (FR-68); the extra `path` names the output file
            // (the host's tolerant parser keeps or drops it freely). In an
            // audio-only session (21.3) the FIRST ANCHORED AUDIO SAMPLE emits
            // this instead — the honest moment audio actually flows.
            if !self.audioOnly {
                emitEvent(["event": "state", "state": "recording", "path": path])
                self.mediaQueue.async { self.isAnnounced = true }
            }
            // Arm the idle heartbeat (Story 20.5 soak fix): a 1 s tick on the
            // media queue that re-appends the last frame whenever the screen
            // goes static and SCK stops delivering. The mic watchdog arms
            // beside it — from here on, a mic that delivers nothing is lost.
            self.mediaQueue.async {
                self.armHeartbeat()
                self.armMicWatchdog()
            }
        }
    }

    /// The heartbeat cadence: one frame period at the 30 fps floor. Dense in
    /// wall-clock time on purpose — see `heartbeatTick`.
    private static let heartbeatInterval = 1.0 / 30.0

    /// Arm the frame-rate idle-heartbeat timer on `mediaQueue` (Story 20.5).
    private func armHeartbeat() {
        guard heartbeatTimer == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: mediaQueue)
        timer.schedule(
            deadline: .now() + Self.heartbeatInterval, repeating: Self.heartbeatInterval,
            leeway: .milliseconds(5))
        timer.setEventHandler { [weak self] in self?.heartbeatTick() }
        timer.resume()
        heartbeatTimer = timer
    }

    /// Build one segment's writer stack (fragmented MP4, H.264 + optional AAC)
    /// and start it writing. Called for segment 0 from `beginCapture` and for
    /// each rotation target on `mediaQueue`. A failure (e.g. a non-writable
    /// directory) throws — the callers surface it as a single `error` event and
    /// a clean exit.
    /// Story 21.3 — ingest one SYSTEM-audio buffer in an audio-only session:
    /// anchors the writer session at the first sample, drives the byte/duration
    /// rotation (audio buffers are all sync samples — any boundary cuts), and
    /// tracks the segment's capture-clock bounds like the video path does.
    private func ingestAudioOnlySample(_ sampleBuffer: CMSampleBuffer, into current: SegmentWriter)
    {
        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        if !sessionStarted {
            current.writer.startSession(atSourceTime: pts)
            sessionStarted = true
            segmentStartPTS = pts
            emitEvent(["event": "state", "state": "recording", "path": current.path])
            isAnnounced = true
        }
        if !rotationInFlight {
            let elapsed = CMTimeSubtract(pts, segmentStartPTS).seconds
            if policy.shouldRotate(
                observedBytes: onDiskBytes(atPath: current.writePath),
                elapsedSeconds: elapsed.isFinite ? elapsed : 0,
                isKeyframe: true,
                isFirstFrameOfSegment: !segmentHasVideo)
            {
                rotateAudio(at: pts, retiring: current)
                // The trigger buffer opens the NEW segment (self.current after
                // the cut) — fall through so no sample is lost at the cut.
            }
        }
        guard let target = self.current, let audioInput = target.audioInput,
            audioInput.isReadyForMoreMediaData
        else { return }
        audioInput.append(sampleBuffer)
        // In audio mode `segmentHasVideo` means "segment has samples" and the
        // (video-named) bounds fields carry AUDIO capture-clock bounds.
        segmentHasVideo = true
        if pts.isNumeric {
            if segmentFirstVideoPTS == nil { segmentFirstVideoPTS = pts.seconds }
            segmentLastVideoPTS = pts.seconds
        }
    }

    /// Story 21.3 — the audio-only rotation: open segment N+1's `.m4a` writer
    /// anchored at the cut PTS, swap it in, retire N (endSession → finish →
    /// `segmentClosed{track:"audio", ptsStart, ptsEnd}` → `recording`). Audio
    /// samples are all sync frames, so any buffer boundary is a legal cut.
    private func rotateAudio(at cutPTS: CMTime, retiring: SegmentWriter) {
        rotationInFlight = true
        emitEvent(["event": "state", "state": "rotating"])
        let next: SegmentWriter
        do {
            next = try makeSegmentWriter(
                path: nextSegmentPath(from: retiring.path), index: retiring.index + 1)
        } catch {
            emitEvent([
                "event": "error",
                "message": "audio segment rotation failed: \(String(describing: error))",
            ])
            exit(0)
        }
        next.writer.startSession(atSourceTime: cutPTS)
        let retiringPTSStart = segmentFirstVideoPTS
        let retiringPTSEnd = segmentLastVideoPTS
        current = next
        segmentStartPTS = cutPTS
        segmentHasVideo = false
        segmentFirstVideoPTS = nil
        segmentLastVideoPTS = nil
        // Mic continuity across the cut (mirrors the video path).
        if micPTSLowerBound.isNumeric, CMTimeCompare(cutPTS, micPTSLowerBound) > 0 {
            micPTSLowerBound = cutPTS
        }

        retiring.writer.endSession(atSourceTime: cutPTS)
        retiring.audioInput?.markAsFinished()
        retiring.micInput?.markAsFinished()
        finalizeGroup.enter()
        retiring.writer.finishWriting { [self] in
            mediaQueue.async { [self] in
                guard retiring.writer.status == .completed else {
                    emitEvent([
                        "event": "error",
                        "message":
                            "audio segment finalize failed: \(retiring.writer.error.map(String.init(describing:)) ?? "unknown")",
                    ])
                    exit(0)
                }
                rotationInFlight = false
                // The bytes are complete; publish them under the final name
                // before anything is said about them (Story 41.3).
                let published = publish(retiring)
                if !stopping {
                    if published {
                        var closed: [String: Any] = [
                            "event": "segmentClosed",
                            "index": retiring.index,
                            "path": retiring.path,
                            "bytes": onDiskBytes(atPath: retiring.path),
                            "track": "audio",
                        ]
                        if let retiringPTSStart { closed["ptsStart"] = retiringPTSStart }
                        if let retiringPTSEnd { closed["ptsEnd"] = retiringPTSEnd }
                        emitEvent(closed)
                    }
                    // `recording` closes the rotation bracket either way: the
                    // NEXT segment is live, and a host left in `rotating`
                    // because a rename failed would be a stuck session.
                    emitEvent(["event": "state", "state": "recording", "path": next.path])
                }
                finalizeGroup.leave()
            }
        }
    }

    /// Story 21.3 — the microphone-only session: NO SCStream at all (the
    /// Screen Recording TCC is never demanded); the 13-14-style parallel
    /// `AVCaptureSession` mic path alone feeds the writer, and the session
    /// anchors on the first mic sample via `appendMicSample`'s audio-only leg.
    private func beginAudioOnlyMicSession(
        path: String, micDeviceId: String?, echoCancellation: Bool
    ) throws {
        wantsAudio = false
        wantsMic = true
        noteMicDevice(uid: micDeviceId ?? AVCaptureDevice.default(for: .audio)?.uniqueID)
        installMicDisconnectObserver()
        // Story 22.7: the same third producer, before the writer — the mic
        // track's channel count is fixed for the whole session by this answer.
        echoCancellationActive = startVoiceProcessingMic(
            requested: echoCancellation, deviceId: micDeviceId)
        micTrackChannels = echoCancellationActive ? 1 : 2
        let first = try makeSegmentWriter(path: path, index: 0)
        // `makeSegmentWriter` has ALREADY started this writer. Calling
        // `startWriting()` a second time raises an ObjC
        // `NSInternalInconsistencyException`, which Swift cannot catch — the
        // sidecar aborts with SIGABRT and the app reports "recording sidecar
        // failed", which is what a mic-only audio-only session did on every
        // build until 2026-08-04. The `|| status == .writing` that was here
        // could never save it: the left operand throws before the right one is
        // evaluated. So assert the state instead of re-asserting the action.
        guard first.writer.status == .writing else {
            throw CaptureError(
                "could not start the audio writer: \(first.writer.error.map(String.init(describing:)) ?? "unknown")"
            )
        }
        mediaQueue.async { [self] in current = first }
        if !echoCancellationActive {
            try startMicCaptureSession(deviceId: micDeviceId)
        }
        logMicStart(picked: micDeviceId != nil)
        mediaQueue.async { [self] in armMicWatchdog() }
        // `recording` is emitted by the first anchored mic sample (the honest
        // moment audio is actually flowing), not here.
    }

    // MARK: - Acoustic echo cancellation (Story 22.7)

    /// Stand up the `'vpio'` echo-cancelling microphone producer when the
    /// session asked for it and the hardware allows it. Returns whether it is
    /// the live mic source; `false` means today's mic path runs verbatim.
    ///
    /// Every rejection is NON-FATAL by contract: an aggregate input, a -66784
    /// `kAUVoiceIOErr_UnexpectedNumberOfInputChannels`, or any other setup
    /// `OSStatus` yields one honest `echoCancellationUnavailable` warning and
    /// the plain mic — never a failed, silent, or half-written recording. The
    /// branch itself is `EchoCancellation.decide`'s (Foundation-only,
    /// unit-tested); this function only performs its side effects.
    private func startVoiceProcessingMic(requested: Bool, deviceId: String?) -> Bool {
        // The pre-flight fact: an aggregate input device can never host the
        // unit (it builds its own private aggregate), and probing costs no TCC
        // prompt and no hardware start.
        var decision = EchoCancellation.decide(
            requested: requested,
            isAggregateInput: requested && VoiceProcessingMic.isAggregateInput(uid: deviceId),
            initStatus: EchoCancellation.okStatus)
        if decision.useVoiceProcessing {
            switch attachVoiceProcessingMic(deviceId: deviceId) {
            case .success:
                return true
            case .failure(let error):
                decision = EchoCancellation.decide(
                    requested: true, isAggregateInput: false, initStatus: error.status)
            }
        }
        if let code = decision.warningCode, let message = decision.warningMessage {
            emitEvent(["event": "warning", "code": code, "message": message])
        }
        return false
    }

    /// Build, start and retain one voice-processing producer feeding the single
    /// `appendMicSample` seam on `mediaQueue`. Shared by the capture-start path
    /// and the mic-loss fallback, so the recovered feed comes up echo-cancelled
    /// through exactly the same code.
    private func attachVoiceProcessingMic(deviceId: String?)
        -> Result<Void, VoiceProcessingError>
    {
        let producer = VoiceProcessingMic(
            deviceUID: deviceId,
            sink: { [weak self] buffer in
                guard let self else { return }
                // The realtime input thread hands off here; writer state stays
                // confined to the one serial media queue, like every source.
                self.mediaQueue.async { self.appendMicSample(buffer) }
            },
            onOutputDeviceChanged: { [weak self] in
                self?.warnEchoReferenceStale()
            })
        do {
            try producer.start()
            voiceProcessingMic = producer
            return .success(())
        } catch let error as VoiceProcessingError {
            producer.stop()
            return .failure(error)
        } catch {
            producer.stop()
            return .failure(
                VoiceProcessingError(stage: "starting echo cancellation", status: -1))
        }
    }

    /// Emit the one-per-session `echoReferenceStale` warning (Story 22.7) — on
    /// `mediaQueue`. The unit is deliberately NOT re-initialized: the echo
    /// reference is bound at initialize time, and tearing the unit down
    /// mid-session would cut the mic track for a device swap the user can hear
    /// for themselves. Honesty over a broken seam.
    private func warnEchoReferenceStale() {
        mediaQueue.async { [self] in
            guard !stopping, !echoReferenceStaleWarned else { return }
            echoReferenceStaleWarned = true
            emitEvent([
                "event": "warning",
                "code": EchoCancellation.staleReferenceCode,
                "message": EchoCancellation.staleReferenceMessage,
            ])
        }
    }

    private func makeSegmentWriter(path: String, index: Int) throws -> SegmentWriter {
        // Story 41.3: the writer's output is the `.partial` name for the whole
        // of the segment's life; `path` is what it is renamed onto at close.
        let url = URL(fileURLWithPath: partialSegmentPath(for: path))
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)

        // Story 21.3: audio-only segments are MPEG-4 audio (`.m4a`) — they
        // play in Music/QuickTime; video sessions stay QuickTime `.mov` (the
        // macOS 26 fragmented-.mp4 muxer bug is video-cadence-driven, and the
        // audio tracks are wall-clock dense by construction — SCK emits
        // silence buffers continuously and the mic path silence-fills).
        let writer = try AVAssetWriter(outputURL: url, fileType: audioOnly ? .m4a : .mov)
        // Fragmented MP4 (~4 s fragments, AD-37): size is observable live and a
        // mid-segment kill loses at most the last fragment. `finishWriting`
        // writes the final `moov`, defragmenting into an ordinary playable file.
        writer.movieFragmentInterval = CMTime(seconds: 4, preferredTimescale: 600)

        // Story 21.3: an audio-only segment carries NO video track at all.
        var videoInput: AVAssetWriterInput?
        if !audioOnly {
            let input = AVAssetWriterInput(
                mediaType: .video,
                outputSettings: videoOutputSettings(width: pixelWidth, height: pixelHeight))
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else {
                throw CaptureError("could not add the video track")
            }
            writer.add(input)
            videoInput = input
        }

        var audioInput: AVAssetWriterInput?
        if wantsAudio {
            let input = AVAssetWriterInput(
                mediaType: .audio,
                outputSettings: [
                    AVFormatIDKey: kAudioFormatMPEG4AAC,
                    AVSampleRateKey: 48_000,
                    AVNumberOfChannelsKey: 2,
                    AVEncoderBitRateKey: 192_000,
                ])
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else {
                throw CaptureError("could not add the AAC audio track")
            }
            writer.add(input)
            audioInput = input
        }

        var micInput: AVAssetWriterInput?
        if wantsMic {
            // The microphone's OWN track (Story 19.3, AD-36): a second AAC
            // input with the same shape as the system-audio one, never
            // premixed — stock players play the tracks together, editors can
            // separate them. The writer's internal converter adapts the
            // device's native format (e.g. a mono mic) to this output shape.
            // Story 22.7: `micTrackChannels` is 1 while echo cancellation is
            // active (the canceller is a mono, voice-band processor) and the
            // historical 2 otherwise — fixed once at capture start, so every
            // segment of a session carries the same mic track shape.
            let input = AVAssetWriterInput(
                mediaType: .audio,
                outputSettings: [
                    AVFormatIDKey: kAudioFormatMPEG4AAC,
                    AVSampleRateKey: 48_000,
                    AVNumberOfChannelsKey: micTrackChannels,
                    AVEncoderBitRateKey: 192_000,
                ])
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else {
                throw CaptureError("could not add the microphone AAC track")
            }
            writer.add(input)
            micInput = input
        }

        guard writer.startWriting() else {
            throw CaptureError(
                "could not start writing: \(writer.error.map(String.init(describing:)) ?? "unknown")"
            )
        }

        return SegmentWriter(
            writer: writer, videoInput: videoInput, audioInput: audioInput, micInput: micInput,
            path: path, index: index)
    }

    /// Stand up the macOS 13–14 microphone path (Story 19.3, AD-36): an
    /// audio-only `AVCaptureSession` whose `AVCaptureAudioDataOutput` delivers
    /// samples on the same serial `mediaQueue` the SCStream uses, feeding the
    /// same per-segment `micInput` the 15+ in-stream `.microphone` output
    /// would — one writer, user-invisible OS split. macOS 15+ never calls this.
    /// A missing/unopenable device throws — surfaced by the caller as a single
    /// honest `error` event, never a hung recording.
    private func startMicCaptureSession(deviceId: String?) throws {
        let device: AVCaptureDevice?
        if let deviceId {
            device = AVCaptureDevice(uniqueID: deviceId)
        } else {
            device = AVCaptureDevice.default(for: .audio)
        }
        guard let device else {
            throw CaptureError("the selected microphone is not available")
        }
        let session = AVCaptureSession()
        let input = try AVCaptureDeviceInput(device: device)
        guard session.canAddInput(input) else {
            throw CaptureError("could not open the microphone input")
        }
        session.addInput(input)
        let output = AVCaptureAudioDataOutput()
        output.setSampleBufferDelegate(self, queue: mediaQueue)
        guard session.canAddOutput(output) else {
            throw CaptureError("could not attach the microphone output")
        }
        session.addOutput(output)
        micSession = session
        // Story 19.4: the concrete device now feeding the mic track (the
        // resolved default when `deviceId` was nil) — the identity
        // `MicHealth.decide` matches removals against.
        noteMicDevice(uid: device.uniqueID)
        // Story 19.4 (closes the 19.3 deferred gap): a yanked device on this
        // path surfaces as a *session runtime error*, not a stream teardown —
        // observe it and route it into the same non-fatal mic-loss branch a
        // device-disconnect notification takes. Never `error`/exit: mic-only
        // loss must not kill the session.
        // Replace (never accumulate) the prior session's runtime-error
        // observer — a fallback re-arms this session (Story 19.4), so one
        // observer must track only the current session.
        if let prior = micSessionRuntimeObserver {
            NotificationCenter.default.removeObserver(prior)
        }
        micSessionRuntimeObserver = NotificationCenter.default.addObserver(
            forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.mediaQueue.async {
                self.handleMicLost(removedDeviceId: self.activeMicDeviceId)
            }
        }
        // `startRunning` blocks while the session spins up — keep it off the
        // request loop and `mediaQueue`. Mic samples arriving before the video
        // anchor are dropped by the append guard, exactly like system audio.
        DispatchQueue.global(qos: .userInitiated).async {
            session.startRunning()
        }
    }

    /// Append one microphone sample to the current segment's mic track (Story
    /// 19.3) — on `mediaQueue`, from either OS path (the `.microphone` stream
    /// output on 15+, the parallel `AVCaptureSession` on 13–14). Mirrors the
    /// system-audio guard: samples before the video anchor (or after stop) are
    /// dropped, and the mic simply follows `current`, splitting at the same
    /// rotation handover boundary as system audio.
    private func appendMicSample(_ sampleBuffer: CMSampleBuffer) {
        guard sampleBuffer.isValid, !stopping else { return }
        // A producer is alive whether or not the writer can take this sample
        // yet — the watchdog measures the feed, not the track.
        let arrived = ProcessInfo.processInfo.systemUptime
        lastMicSampleUptime = arrived
        trackMicSilence(sampleBuffer, now: arrived)
        let anchorPTS = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        // Story 21.3: in an audio-only session the mic may be the ONLY source
        // (no SCStream at all) — the first mic sample then anchors the writer
        // session, and (when system audio is off) mic samples drive the
        // byte/duration rotation.
        if audioOnly, let target = current {
            if !sessionStarted {
                target.writer.startSession(atSourceTime: anchorPTS)
                sessionStarted = true
                segmentStartPTS = anchorPTS
                segmentHasVideo = true
                emitEvent(["event": "state", "state": "recording", "path": target.path])
                isAnnounced = true
            }
            if !wantsAudio, !rotationInFlight {
                let elapsed = CMTimeSubtract(anchorPTS, segmentStartPTS).seconds
                if policy.shouldRotate(
                    observedBytes: onDiskBytes(atPath: target.writePath),
                    elapsedSeconds: elapsed.isFinite ? elapsed : 0,
                    isKeyframe: true,
                    isFirstFrameOfSegment: false)
                {
                    rotateAudio(at: anchorPTS, retiring: target)
                }
            }
            if anchorPTS.isNumeric {
                if segmentFirstVideoPTS == nil { segmentFirstVideoPTS = anchorPTS.seconds }
                segmentLastVideoPTS = anchorPTS.seconds
            }
        }
        guard sessionStarted,
            let micInput = current?.micInput, micInput.isReadyForMoreMediaData
        else { return }
        let pts = anchorPTS
        // Lower-bound PTS trim (Story 19.4): real samples, silence-fill, and a
        // fallback source all share the one written-tail cursor — a sample
        // landing below it (a late buffer from a dying device, a fallback
        // overlapping an already-silence-filled span) would rewind the track's
        // timeline, so it is dropped rather than appended out of order.
        if pts.isNumeric, micPTSLowerBound.isNumeric, CMTimeCompare(pts, micPTSLowerBound) < 0 {
            return
        }
        micInput.append(sampleBuffer)
        appendMicToCamera(sampleBuffer)
        // A real mic sample flowing again ends the lost span — the
        // silence-fill (which only pads while `micLost`) yields to it.
        micLost = false
        if pts.isNumeric {
            let duration = CMSampleBufferGetDuration(sampleBuffer)
            micPTSLowerBound = duration.isNumeric ? CMTimeAdd(pts, duration) : pts
        }
    }

    /// Mirror one mic sample into the camera file's own mic track (Story
    /// 22.4) — on `mediaQueue`. The SAME `CMSampleBuffer` may feed two
    /// different writers' inputs; only the append targets differ. Guards
    /// mirror the camera-video path: nothing lands before the camera writer's
    /// session is started (append-before-startSession is illegal) or after a
    /// camera loss finalized the file. The screen-side `micPTSLowerBound`
    /// trim already ran in the caller, so ordering holds here too.
    private func appendMicToCamera(_ sampleBuffer: CMSampleBuffer) {
        guard cameraSessionStarted, !cameraLost,
            let mic = currentCamera?.micInput, mic.isReadyForMoreMediaData
        else { return }
        mic.append(sampleBuffer)
    }

    // MARK: - Microphone hot-unplug resilience (Story 19.4)

    /// Drive the identical mic-loss branch a real hardware unplug takes — the
    /// NDJSON-RPC test hook (`simulateMicRemoval`). With no active session
    /// this is a clean no-op (the smoke asserts a clean exit 0); with a
    /// mic-off session `MicHealth.decide` makes it a no-op on `mediaQueue`.
    func simulateMicRemoval() {
        guard isActive else { return }
        mediaQueue.async { [self] in
            handleMicLost(removedDeviceId: activeMicDeviceId)
        }
    }

    /// Observe device disconnects for the mic-loss path (Story 19.4) — the
    /// notification fires for every `AVCaptureDevice`, so non-audio devices
    /// are filtered here; whether THIS removal matters is `MicHealth.decide`'s
    /// call (the same pure branch the simulated removal drives).
    private func installMicDisconnectObserver() {
        let token = NotificationCenter.default.addObserver(
            forName: AVCaptureDevice.wasDisconnectedNotification, object: nil, queue: nil
        ) { [weak self] note in
            guard let self,
                let device = note.object as? AVCaptureDevice, device.hasMediaType(.audio)
            else { return }
            let removedId = device.uniqueID
            self.mediaQueue.async { self.handleMicLost(removedDeviceId: removedId) }
        }
        micObservers.append(token)
    }

    /// The one mic-loss branch (Story 19.4) — on `mediaQueue`, fed by a device
    /// disconnect, a 13–14 session runtime error, the mic watchdog (a feed
    /// that went quiet, `cause: .stalled`), or `simulateMicRemoval`. NEVER
    /// emits `error` and never exits: mic loss is non-fatal — video + system
    /// audio keep rolling, the mic track is silence-filled, and a fallback to
    /// the system default input is attempted. The host renders the sticky
    /// warning and writes it, with the `log` lines below, to `keeper.log`.
    private func handleMicLost(removedDeviceId: String?, cause: MicHealth.Cause = .removed) {
        guard !stopping else { return }
        // Idempotent while already lost (Story 19.4): a repeated disconnect
        // notification, the fallback session's own runtime error, or a repeated
        // `simulateMicRemoval` must not re-emit the warning or re-attempt
        // fallback. A real sample flowing again clears `micLost`
        // (`appendMicSample`), so a genuine second loss after recovery still
        // warns.
        guard !micLost else { return }
        let decision = MicHealth.decide(
            micEnabled: wantsMic,
            removedDeviceId: removedDeviceId,
            activeDeviceId: activeMicDeviceId,
            fallbackAvailable: AVCaptureDevice.default(for: .audio) != nil,
            cause: cause)
        guard decision.shouldWarn else { return }
        emitLog(
            .warn,
            cause == .stalled
                ? "microphone \(describeMic()) delivered no sound for \(Int(MicHealth.stallSeconds)) s"
                : "microphone \(describeMic()) was disconnected")
        emitEvent([
            "event": "warning",
            "code": decision.code,
            "message": decision.message,
        ])
        micLost = true
        startSilenceFill()
        if decision.fallbackToDefault {
            attemptMicFallback()
        }
    }

    /// Attempt to re-feed the mic track from the system default input (Story
    /// 19.4) — on `mediaQueue`. Reuses the 13–14 parallel-AVCaptureSession
    /// machinery on every OS version. On 15+ the SCStream's own `.microphone`
    /// output is retired first (`micRidesStream`): its samples are dropped
    /// from here on, so the track has exactly one producer — a stream mic
    /// that later wakes up on some other device cannot interleave into it.
    /// Best-effort: a failure downgrades the warning to the honest no-input
    /// message (last-write-wins on the host) and the track stays
    /// silence-filled.
    private func attemptMicFallback() {
        micRidesStream = false
        // Retire a dead 13–14 session first — off the media queue
        // (`stopRunning` blocks, and its output delivers here).
        if let dead = micSession {
            micSession = nil
            DispatchQueue.global(qos: .userInitiated).async { dead.stopRunning() }
        }
        // Story 22.7: an echo-cancelled session recovers echo-cancelled. The
        // dead unit is disposed and a FRESH one is bound to the system default
        // input — the mic track's channel count is untouched either way
        // (decided once at capture start), so the rotation never sees a
        // segment whose shape changed mid-session. Only if that restart fails
        // does the session drop to the plain mic, with the honest warning.
        if echoCancellationActive {
            voiceProcessingMic?.stop()
            voiceProcessingMic = nil
            switch attachVoiceProcessingMic(deviceId: nil) {
            case .success:
                noteMicDevice(uid: AVCaptureDevice.default(for: .audio)?.uniqueID)
                emitLog(.warn, "microphone: now recording from \(describeMic()) (echo cancelled)")
                return
            case .failure:
                echoCancellationActive = false
                emitEvent([
                    "event": "warning",
                    "code": EchoCancellation.warningCode,
                    "message": EchoCancellation.unavailableMessage,
                ])
            }
        }
        do {
            try startMicCaptureSession(deviceId: nil)
            emitLog(.warn, "microphone: now recording from \(describeMic())")
        } catch {
            emitLog(.warn, "microphone: no input to fall back to (\(error))")
            emitEvent([
                "event": "warning",
                "code": MicHealth.warningCode,
                "message": MicHealth.noInputMessage,
            ])
        }
    }

    // MARK: - Microphone watchdog, silence check and log lines

    /// Record which device feeds the mic track: its uniqueID for
    /// `MicHealth.decide`, its name for the log and the silence warning.
    private func noteMicDevice(uid: String?) {
        let device = uid.flatMap { AVCaptureDevice(uniqueID: $0) }
        activeMicDeviceId = uid
        activeMicDeviceName = device?.localizedName
        activeMicIsLaptopsOwn = device?.isLaptopsOwn ?? false
        micSilence.opened(
            isBluetooth: device?.isBluetooth ?? false, now: ProcessInfo.processInfo.systemUptime)
    }

    /// The mic as a log line names it: `“MacBook Air Microphone” (BuiltIn…)`.
    private func describeMic() -> String {
        let name = activeMicDeviceName.map { "“\($0)”" } ?? "(unnamed device)"
        return "\(name) [\(activeMicDeviceId ?? "unknown id")]"
    }

    /// The one `keeper.log` line naming the microphone a session opened —
    /// the fact nobody could read back after the recording that lost a voice.
    private func logMicStart(picked: Bool) {
        let producer: String
        if echoCancellationActive {
            producer = "voice processing"
        } else if micRidesStream {
            producer = "ScreenCaptureKit"
        } else {
            producer = "AVCaptureSession"
        }
        emitLog(
            .info,
            "microphone: recording from \(describeMic()), "
                + "\(picked ? "picked in keeper" : "the system default input"), via \(producer)")
    }

    /// Arm the mic watchdog (on `mediaQueue`, once): every half second it asks
    /// whether the live producer has delivered anything in
    /// `MicHealth.stallSeconds`, and routes a dead feed into the one mic-loss
    /// branch. The clock starts now, so a microphone that never delivers a
    /// first sample is caught too.
    private func armMicWatchdog() {
        guard wantsMic, micWatchdogTimer == nil, !stopping else { return }
        lastMicSampleUptime = ProcessInfo.processInfo.systemUptime
        let timer = DispatchSource.makeTimerSource(queue: mediaQueue)
        timer.schedule(deadline: .now() + .milliseconds(500), repeating: .milliseconds(500))
        timer.setEventHandler { [weak self] in self?.micWatchdogTick() }
        timer.resume()
        micWatchdogTimer = timer
    }

    /// One watchdog check, on `mediaQueue`. Quiet while the mic is already
    /// lost (the fallback's own first sample re-arms it) and before the
    /// session is anchored (a warning is only legal on a live session).
    ///
    /// A lost one that nothing took the place of sends no zeros either, and
    /// the person's voice is as missing: the alarm counts it as silent.
    private func micWatchdogTick() {
        guard !stopping, sessionStarted else { return }
        let now = ProcessInfo.processInfo.systemUptime
        if micLost {
            mindMicSilence(isSilent: true, now: now, length: 0)
            return
        }
        guard MicHealth.isStalled(lastSampleUptime: lastMicSampleUptime, now: now) else { return }
        handleMicLost(removedDeviceId: nil, cause: .stalled)
    }

    /// Follow runs of digital silence on the mic feed (on `mediaQueue`) and say
    /// so while the person can still do something about it: a warning they see,
    /// a sound they hear, and a `keeper.log` line, again and again until it is
    /// heard or they say that they know. A real microphone is never exactly
    /// zero, so this is the one symptom a closed lid, a wrong default input (a
    /// virtual device) or a muted input cannot hide.
    private func trackMicSilence(_ sampleBuffer: CMSampleBuffer, now: Double) {
        guard let silent = isDigitalSilence(sampleBuffer) else { return }
        let length = CMSampleBufferGetDuration(sampleBuffer).seconds
        // One that does not say how long it is counts as short as they come.
        mindMicSilence(isSilent: silent, now: now, length: length > 0 ? length : 0.01)
    }

    private func mindMicSilence(isSilent: Bool, now: Double, length: Double) {
        let isMicOff = { [activeMicIsLaptopsOwn] in activeMicIsLaptopsOwn && Lid.isClosed }
        let said = micSilence.hear(
            isSilent: isSilent, now: now, length: length,
            mayWarn: sessionStarted && isAnnounced, isCancelled: echoCancellationActive, lastComputerSound: lastComputerSoundUptime,
            isLidClosed: isMicOff)
        if said != nil { tellSilentSoFar() }
        switch said {
        case .raised(let loss):
            emitLog(
                .warn,
                "microphone \(describeMic()) has delivered only digital silence for "
                    + "\(Int(now - (micSilence.began ?? now))) s"
                    + (loss == .everything ? ", and the computer no sound" : ""))
            emitEvent(micAlarm("warning", of: loss))
            alarmSound.play()
        case .changed(let loss, let isQuiet):
            tellMicAlarmChanged(loss, isQuiet: isQuiet)
        case .ended(let seconds):
            alarmSound.stop()
            emitLog(.warn, "microphone \(describeMic()) is sending sound again")
            emitEvent([
                "event": "warningEnded",
                "code": MicSilence.code,
                "message": MicSilence.endedMessage(
                    deviceName: activeMicDeviceName, seconds: seconds),
            ])
        case nil:
            break
        }
    }

    /// What the finished recording says of itself: with each word of the alarm, so
    /// that the host knows it should this process die, and as the recording stops.
    private func tellSilentSoFar() {
        let seconds = micSilence.silentSoFar(now: ProcessInfo.processInfo.systemUptime)
        if seconds > 0 { emitEvent(["event": "silentSoFar", "seconds": seconds]) }
    }

    /// The alarm as the wire has it: what is lost, and what helps.
    private func micAlarm(_ event: String, of loss: MicSilence.Loss) -> [String: Any] {
        [
            "event": event,
            "code": MicSilence.code(of: loss),
            "message": MicSilence.message(
                deviceName: activeMicDeviceName, isOff: activeMicIsLaptopsOwn && Lid.isClosed,
                loss: loss, isComputerRecorded: wantsAudio),
        ]
    }

    /// What is shown of the alarm changes, and nobody is called for it.
    private func tellMicAlarmChanged(_ loss: MicSilence.Loss, isQuiet: Bool) {
        var changed = micAlarm("warningChanged", of: loss)
        changed["quiet"] = isQuiet
        emitEvent(changed)
    }

    /// The person knows that the microphone is silent and records without it
    /// (the host's `quietMicAlarm`): nothing is said of it until it is heard again.
    func quietMicAlarm() {
        guard isActive else { return }
        mediaQueue.async { [self] in
            alarmSound.stop()
            guard case .changed(let loss, let isQuiet) = micSilence.quiet() else { return }
            tellMicAlarmChanged(loss, isQuiet: isQuiet)
        }
    }

    /// Whether every byte of the sample's PCM is zero; `nil` when the buffer
    /// carries no readable data (then it says nothing either way).
    private func isDigitalSilence(_ sampleBuffer: CMSampleBuffer) -> Bool? {
        guard let block = CMSampleBufferGetDataBuffer(sampleBuffer) else { return nil }
        let total = CMBlockBufferGetDataLength(block)
        guard total > 0 else { return nil }
        var offset = 0
        while offset < total {
            var length = 0
            var pointer: UnsafeMutablePointer<CChar>?
            guard
                CMBlockBufferGetDataPointer(
                    block, atOffset: offset, lengthAtOffsetOut: &length, totalLengthOut: nil,
                    dataPointerOut: &pointer) == kCMBlockBufferNoErr,
                let pointer, length > 0
            else { return nil }
            if !MicHealth.isDigitalSilence(UnsafeRawBufferPointer(start: pointer, count: length)) {
                return false
            }
            offset += length
        }
        return true
    }

    /// Arm the repeating silence-fill (Story 19.4) — on `mediaQueue`. While
    /// the mic is lost the track is padded with generated LPCM silence from
    /// the written tail forward, so the file carries an explicit silent span
    /// instead of a gap (the writer's AAC converter encodes it like any device
    /// format). Armed once; the handler self-gates on `micLost`.
    private func startSilenceFill() {
        guard silenceTimer == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: mediaQueue)
        timer.schedule(deadline: .now() + .milliseconds(250), repeating: .milliseconds(250))
        timer.setEventHandler { [weak self] in self?.appendSilenceChunk() }
        timer.resume()
        silenceTimer = timer
    }

    /// Append silence up to "now" (host clock — the same timeline SCStream
    /// and AVCaptureSession stamp samples with), on `mediaQueue`, in buffers of
    /// at most 100 ms — measured on macOS 27, every one-second buffer handed
    /// to the AAC writer came out with a full-scale click at its start, and
    /// 100 ms buffers came out clean. The fill cursor is the shared
    /// written-tail lower bound, and it may reach back up to `maxBackfill`: the
    /// watchdog only notices a dead feed `MicHealth.stallSeconds` after its
    /// last sample, and that stretch must be filled too, or every later mic
    /// sample would sit seconds early against the video. A cursor further
    /// behind (a stalled queue) is clamped so one tick never fabricates
    /// minutes of audio.
    private func appendSilenceChunk() {
        guard micLost, !stopping, sessionStarted, let micInput = current?.micInput else { return }
        let sampleRate: Int32 = 48_000
        let now = CMClockGetTime(CMClockGetHostTimeClock())
        let maxBackfill = CMTime(value: CMTimeValue(sampleRate) * 5, timescale: sampleRate)  // 5 s
        let tick = CMTime(value: CMTimeValue(sampleRate / 4), timescale: sampleRate)  // 250 ms
        var cursor = micPTSLowerBound
        if !cursor.isNumeric || CMTimeCompare(CMTimeSubtract(now, cursor), maxBackfill) > 0 {
            cursor = CMTimeSubtract(now, tick)
        }
        while micInput.isReadyForMoreMediaData {
            let duration = CMTimeSubtract(now, cursor)
            guard duration.isNumeric, duration.seconds > 0 else { return }
            let frames = min(
                Int(sampleRate / 10), Int((duration.seconds * Double(sampleRate)).rounded(.down)))
            guard frames > 0, let buffer = makeSilenceBuffer(at: cursor, frames: frames) else {
                return
            }
            micInput.append(buffer)
            appendMicToCamera(buffer)
            cursor = CMTimeAdd(cursor, CMTime(value: CMTimeValue(frames), timescale: sampleRate))
            micPTSLowerBound = cursor
        }
    }

    /// Build a mono 16-bit 48 kHz LPCM buffer of `frames` zero samples at
    /// `pts` (Story 19.4). Nil on any CoreMedia failure — the tick simply
    /// retries; never a crash.
    private func makeSilenceBuffer(at pts: CMTime, frames: Int) -> CMSampleBuffer? {
        if silenceFormatDescription == nil {
            var asbd = AudioStreamBasicDescription(
                mSampleRate: 48_000, mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
                mBytesPerPacket: 2, mFramesPerPacket: 1, mBytesPerFrame: 2,
                mChannelsPerFrame: 1, mBitsPerChannel: 16, mReserved: 0)
            var format: CMFormatDescription?
            guard
                CMAudioFormatDescriptionCreate(
                    allocator: kCFAllocatorDefault, asbd: &asbd, layoutSize: 0, layout: nil,
                    magicCookieSize: 0, magicCookie: nil, extensions: nil,
                    formatDescriptionOut: &format) == noErr
            else { return nil }
            silenceFormatDescription = format
        }
        guard let format = silenceFormatDescription else { return nil }
        let bytes = frames * 2
        var blockBuffer: CMBlockBuffer?
        guard
            CMBlockBufferCreateWithMemoryBlock(
                allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: bytes,
                blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
                dataLength: bytes, flags: 0, blockBufferOut: &blockBuffer) == noErr,
            let block = blockBuffer,
            CMBlockBufferFillDataBytes(
                with: 0, blockBuffer: block, offsetIntoDestination: 0, dataLength: bytes) == noErr
        else { return nil }
        var sampleBuffer: CMSampleBuffer?
        guard
            CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format,
                sampleCount: frames, presentationTimeStamp: pts, packetDescriptions: nil,
                sampleBufferOut: &sampleBuffer) == noErr
        else { return nil }
        return sampleBuffer
    }

    // MARK: - AVCapture(Audio|Video)DataOutputSampleBufferDelegate (on mediaQueue)

    /// The two AVCapture data-output delegate protocols share this one
    /// selector: the mic's `AVCaptureAudioDataOutput` (macOS 13–14 path +
    /// the 19.4 fallback feed) and the camera's `AVCaptureVideoDataOutput`
    /// (Story 20.1) both deliver here — dispatch on the output type.
    func captureOutput(
        _ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        if output is AVCaptureVideoDataOutput {
            appendCameraSample(sampleBuffer)
        } else {
            appendMicSample(sampleBuffer)
        }
    }

    // MARK: - Webcam as a separate synchronized file (Story 20.1, FR-70)

    /// The `camera-####.mov` path for segment `index`, beside the
    /// host-supplied screen basename in the same session folder. Same-index
    /// pairing with `screen-####` is the alignment contract (NFR-22).
    private func cameraSegmentPath(index: Int) -> String {
        sessionDirectory + String(format: "camera-%04d.mov", index)
    }

    /// Stand up the camera leg (Story 20.1): resolve the device (a picked
    /// uniqueID that vanished falls back to the system default camera — the
    /// I/O-matrix contract, never an abort; NO camera at all is an honest
    /// start failure, the mic precedent), read its native pixel size, build
    /// segment 0's video-only writer, and attach an `AVCaptureVideoDataOutput`
    /// delivering on `mediaQueue`. A throw here surfaces as the caller's
    /// single honest `error` event — never a hung recording.
    private func setupCamera(deviceId: String?, screenPath: String) throws {
        let device: AVCaptureDevice?
        if let deviceId {
            device = AVCaptureDevice(uniqueID: deviceId) ?? AVCaptureDevice.default(for: .video)
        } else {
            device = AVCaptureDevice.default(for: .video)
        }
        guard let device else {
            throw CaptureError("the selected camera is not available")
        }
        // The camera file is encoded at the device's native active-format
        // size — the camera never inherits the display's dimensions.
        let dimensions = CMVideoFormatDescriptionGetDimensions(
            device.activeFormat.formatDescription)
        cameraPixelWidth = max(2, Int(dimensions.width))
        cameraPixelHeight = max(2, Int(dimensions.height))
        // `camera-####.mov` rides beside the host-supplied screen basename.
        if let slash = screenPath.lastIndex(of: "/") {
            sessionDirectory = String(screenPath[...slash])
        } else {
            sessionDirectory = ""
        }
        // The identity `CameraHealth.decide` matches removals against.
        activeCameraDeviceId = device.uniqueID

        let session = AVCaptureSession()
        let input = try AVCaptureDeviceInput(device: device)
        guard session.canAddInput(input) else {
            throw CaptureError("could not open the camera input")
        }
        session.addInput(input)
        let output = AVCaptureVideoDataOutput()
        output.setSampleBufferDelegate(self, queue: mediaQueue)
        guard session.canAddOutput(output) else {
            throw CaptureError("could not attach the camera output")
        }
        session.addOutput(output)
        cameraSession = session
        currentCamera = try makeCameraSegmentWriter(index: 0)
        installCameraDisconnectObserver()
        // A yanked camera on this path can surface as a *session runtime
        // error* rather than a device disconnect — route it into the same
        // non-fatal camera-loss branch. Never `error`/exit: camera-only loss
        // must not kill the session (the 19.4 mic precedent).
        cameraSessionRuntimeObserver = NotificationCenter.default.addObserver(
            forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.mediaQueue.async {
                self.handleCameraLost(removedDeviceId: self.activeCameraDeviceId)
            }
        }
        // `startRunning` blocks while the session spins up — keep it off the
        // request loop and `mediaQueue`. Camera samples arriving before the
        // screen anchor are dropped by the append guard, like every other
        // non-video source.
        DispatchQueue.global(qos: .userInitiated).async {
            session.startRunning()
        }
    }

    /// Build one camera segment's video-only writer (fragmented MP4, H.264 at
    /// the device's native size) and start it writing — the `SegmentWriter`
    /// stack with the audio/mic inputs nil. Called for segment 0 from
    /// `setupCamera` and for each screen-driven rotation on `mediaQueue`.
    private func makeCameraSegmentWriter(index: Int) throws -> SegmentWriter {
        let path = cameraSegmentPath(index: index)
        let url = URL(fileURLWithPath: partialSegmentPath(for: path))
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        // Same ~4 s fragment cadence as the screen writer (AD-37): a
        // mid-session kill loses at most the last fragment of either file.
        writer.movieFragmentInterval = CMTime(seconds: 4, preferredTimescale: 600)
        let videoInput = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: videoOutputSettings(
                width: cameraPixelWidth, height: cameraPixelHeight,
                // A webcam-sized stream, not the display's budget.
                bitRate: 4_000_000))
        // Story 22.4: when the mic source is on, the camera file carries the
        // mic as its OWN separate AAC track too (never premixed) — a webcam
        // clip is then self-contained for talking-head use. Story 22.7: the
        // same `micTrackChannels` the screen writer uses, so the camera file's
        // mic track is byte-for-byte the same processed audio.
        var cameraMicInput: AVAssetWriterInput?
        if wantsMic {
            let mic = AVAssetWriterInput(
                mediaType: .audio,
                outputSettings: [
                    AVFormatIDKey: kAudioFormatMPEG4AAC,
                    AVSampleRateKey: 48_000,
                    AVNumberOfChannelsKey: micTrackChannels,
                    AVEncoderBitRateKey: 192_000,
                ])
            mic.expectsMediaDataInRealTime = true
            if writer.canAdd(mic) {
                writer.add(mic)
                cameraMicInput = mic
            }
        }
        videoInput.expectsMediaDataInRealTime = true
        guard writer.canAdd(videoInput) else {
            throw CaptureError("could not add the camera H.264 video track")
        }
        writer.add(videoInput)
        guard writer.startWriting() else {
            throw CaptureError(
                "could not start the camera writer: \(writer.error.map(String.init(describing:)) ?? "unknown")"
            )
        }
        return SegmentWriter(
            writer: writer, videoInput: videoInput, audioInput: nil, micInput: cameraMicInput,
            path: path, index: index)
    }

    /// Append one camera sample to the current camera segment (Story 20.1) —
    /// on `mediaQueue`. Mirrors the mic guard: samples before the SCREEN
    /// anchor (or after stop / after a camera loss) are dropped. The camera
    /// writer is anchored at the SHARED screen session anchor, not its own
    /// first frame — `SCStream` and `AVCaptureSession` both stamp against
    /// `CMClockGetHostTimeClock`, so the two files share one timeline, and
    /// reporting the shared anchor as `ptsStart` keeps segment 0's same-index
    /// starts within one frame even when the camera warms up seconds after
    /// the screen (the NFR-22 alignment gate).
    private func appendCameraSample(_ sampleBuffer: CMSampleBuffer) {
        guard sampleBuffer.isValid, !stopping, !cameraLost, sessionStarted,
            let camera = currentCamera
        else { return }
        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        if !cameraSessionStarted {
            // Anchor at the screen's session anchor, not this (possibly
            // warm-up-delayed) camera frame: appending at `pts` ≥ the anchor
            // is valid (pre-anchor camera samples were dropped above), and
            // the reported `ptsStart` must be the shared boundary or segment
            // 0 would be misaligned by the whole camera warm-up.
            let anchor = sessionAnchorPTS ?? pts
            camera.writer.startSession(atSourceTime: anchor)
            cameraSessionStarted = true
            if anchor.isNumeric { cameraSegmentFirstVideoPTS = anchor.seconds }
        }
        guard camera.videoInput?.isReadyForMoreMediaData == true else { return }
        camera.videoInput?.append(sampleBuffer)
        cameraSegmentHasVideo = true
        // Track the last REAL appended PTS (`ptsEnd`) in original
        // capture-clock seconds — the muxer rebases the file's own timeline
        // to 0, so the host-clock bounds exist only here (Story 17.4 rule).
        // `ptsStart` was fixed at anchor time and is never overwritten; the
        // first numeric frame only backfills it when the anchor itself was
        // non-numeric (a NaN would break the segment's JSON event line).
        if pts.isNumeric {
            let seconds = pts.seconds
            if cameraSegmentFirstVideoPTS == nil { cameraSegmentFirstVideoPTS = seconds }
            cameraSegmentLastVideoPTS = seconds
        }
    }

    /// Cut the camera writer at the screen's rotation keyframe PTS — called
    /// from `rotate(...)` inside the SAME `mediaQueue` critical section, so
    /// same-index `screen-####`/`camera-####` files share one boundary. The
    /// screen is the rotation master (AD-37); the camera never rotates on its
    /// own byte budget. Every camera-only failure here is NON-FATAL: the
    /// camera leg ends early with a `cameraLost` warning while the screen
    /// rotation proceeds untouched.
    private func rotateCameraAtScreenBoundary(keyframePTS: CMTime, nextIndex: Int) {
        guard wantsCamera, !cameraLost, let retiring = currentCamera else { return }
        // A camera segment that received no REAL frame cannot be finalized —
        // retire it empty (drop the file) and advance to the new index so
        // same-index pairing holds once frames flow. The replacement is
        // anchored at the shared boundary right away (and marked started, so
        // a later append never lands in an unstarted writer) — its reported
        // `ptsStart` is the boundary, like every rotated segment's.
        guard cameraSessionStarted, cameraSegmentHasVideo else {
            retiring.writer.cancelWriting()
            try? FileManager.default.removeItem(atPath: retiring.writePath)
            currentCamera = nil
            do {
                let next = try makeCameraSegmentWriter(index: nextIndex)
                next.writer.startSession(atSourceTime: keyframePTS)
                cameraSessionStarted = true
                cameraSegmentFirstVideoPTS = keyframePTS.isNumeric ? keyframePTS.seconds : nil
                cameraSegmentLastVideoPTS = nil
                cameraSegmentHasVideo = false
                currentCamera = next
            } catch {
                failCameraNonFatally(
                    message: "camera segment rotation failed — the camera file ends here; "
                        + "screen recording continues")
            }
            return
        }
        let next: SegmentWriter
        do {
            next = try makeCameraSegmentWriter(index: nextIndex)
        } catch {
            failCameraNonFatally(
                message: "camera segment rotation failed — the camera file ends here; "
                    + "screen recording continues")
            return
        }
        // The retiring camera segment's host-clock PTS bounds — read here,
        // before the swap resets them (the Story 17.4 screen rule).
        let retiringPTSStart = cameraSegmentFirstVideoPTS
        let retiringPTSEnd = cameraSegmentLastVideoPTS
        // The new camera file opens at the SAME screen keyframe boundary PTS,
        // and the BOUNDARY is its reported `ptsStart` — not the next camera
        // frame, which may lag or drop at the cut — keeping same-index starts
        // within one frame period (the NFR-22 alignment gate). A non-numeric
        // cut PTS leaves the bound nil rather than seeding a NaN (the screen
        // rotation's rule); the first numeric frame then backfills it.
        next.writer.startSession(atSourceTime: keyframePTS)
        currentCamera = next
        cameraSegmentFirstVideoPTS = keyframePTS.isNumeric ? keyframePTS.seconds : nil
        cameraSegmentLastVideoPTS = nil
        cameraSegmentHasVideo = false
        retiring.videoInput?.markAsFinished()
        retiring.micInput?.markAsFinished()
        finalizeGroup.enter()
        retiring.writer.finishWriting { [self] in
            mediaQueue.async { [self] in
                if retiring.writer.status == .completed {
                    // Publish before announcing, and publish even while
                    // stopping (Story 41.3): the bytes are complete, so the
                    // final name is theirs whether or not anyone is told.
                    let published = publish(retiring)
                    // While stopping, the host is in `Stopping` — a
                    // segmentClosed now would be an illegal transition; the
                    // stop path owns all remaining signalling.
                    if !stopping, published {
                        var closed: [String: Any] = [
                            "event": "segmentClosed",
                            "index": retiring.index,
                            "path": retiring.path,
                            "bytes": onDiskBytes(atPath: retiring.path),
                            "track": "camera",
                        ]
                        if let retiringPTSStart { closed["ptsStart"] = retiringPTSStart }
                        if let retiringPTSEnd { closed["ptsEnd"] = retiringPTSEnd }
                        emitEvent(closed)
                    }
                } else if !stopping {
                    // A camera-only finalize failure is non-fatal by contract
                    // — warn, never `error`, never exit (screen owns the
                    // session's fate). It is terminal for the CAMERA leg,
                    // though: by the time this retiring-writer completion runs
                    // the replacement writer is already live, so route through
                    // `failCameraNonFatally` to stop and drop it too. Otherwise
                    // the sticky `cameraLost` warning ("the camera file ends
                    // here") would fire while later camera segments keep
                    // recording — a lie. This mirrors every other camera-fault
                    // path (device loss, rotation-writer creation failure).
                    failCameraNonFatally(
                        message: "camera segment finalize failed — the camera file ends here; "
                            + "screen recording continues")
                }
                finalizeGroup.leave()
            }
        }
    }

    /// Drive the identical camera-loss branch a real hardware unplug takes —
    /// the NDJSON-RPC test hook (`simulateCameraRemoval`). With no active
    /// session this is a clean no-op; with a camera-off session
    /// `CameraHealth.decide` makes it a no-op on `mediaQueue`.
    func simulateCameraRemoval() {
        guard isActive else { return }
        mediaQueue.async { [self] in
            handleCameraLost(removedDeviceId: activeCameraDeviceId)
        }
    }

    /// Observe device disconnects for the camera-loss path — the notification
    /// fires for every `AVCaptureDevice`, so non-video devices are filtered
    /// here; whether THIS removal matters is `CameraHealth.decide`'s call
    /// (the same pure branch the simulated removal drives).
    private func installCameraDisconnectObserver() {
        let token = NotificationCenter.default.addObserver(
            forName: AVCaptureDevice.wasDisconnectedNotification, object: nil, queue: nil
        ) { [weak self] note in
            guard let self,
                let device = note.object as? AVCaptureDevice, device.hasMediaType(.video)
            else { return }
            let removedId = device.uniqueID
            self.mediaQueue.async { self.handleCameraLost(removedDeviceId: removedId) }
        }
        cameraObservers.append(token)
    }

    /// The one camera-loss branch (Story 20.1) — on `mediaQueue`, fed by a
    /// device disconnect, a camera-session runtime error, or
    /// `simulateCameraRemoval` (identical path for all three). NEVER emits
    /// `error` and never exits: camera loss is non-fatal — the screen (and
    /// audio) keep rolling, the current `camera-####.mov` finalizes early
    /// (no black-fill), and the host renders the sticky `cameraLost` warning.
    private func handleCameraLost(removedDeviceId: String?) {
        guard !stopping, !cameraLost else { return }
        let decision = CameraHealth.decide(
            cameraEnabled: wantsCamera,
            removedDeviceId: removedDeviceId,
            activeDeviceId: activeCameraDeviceId)
        guard decision.shouldWarn else { return }
        emitEvent([
            "event": "warning",
            "code": decision.code,
            "message": decision.message,
        ])
        cameraLost = true
        finalizeCameraEarly()
    }

    /// Non-fatal camera fault with an honest, cause-specific message (a
    /// rotation writer failure rather than a device removal): same warning
    /// code, same early finalize — the wire consumer sees one `cameraLost`
    /// surface either way.
    private func failCameraNonFatally(message: String) {
        guard !cameraLost else { return }
        cameraLost = true
        emitEvent([
            "event": "warning",
            "code": CameraHealth.warningCode,
            "message": message,
        ])
        finalizeCameraEarly()
    }

    /// Finalize the current camera file early (Story 20.1) — on `mediaQueue`.
    /// The camera leg ends here for the session: the capture session winds
    /// down (off the media queue — `stopRunning` blocks), the writer's `moov`
    /// is written so the partial file stays playable, and its `segmentClosed
    /// {track:"camera"}` reports the host-clock bounds it accumulated. A
    /// writer without a REAL appended frame — un-anchored OR anchored at the
    /// boundary but frameless — is cancelled and its file dropped: a
    /// zero-frame `camera-####.mov` would be unplayable noise in the ledger.
    private func finalizeCameraEarly() {
        if let session = cameraSession {
            cameraSession = nil
            DispatchQueue.global(qos: .userInitiated).async { session.stopRunning() }
        }
        guard let camera = currentCamera else { return }
        currentCamera = nil
        guard cameraSessionStarted, camera.writer.status == .writing,
            cameraSegmentHasVideo
        else {
            camera.writer.cancelWriting()
            try? FileManager.default.removeItem(atPath: camera.writePath)
            return
        }
        let ptsStart = cameraSegmentFirstVideoPTS
        let ptsEnd = cameraSegmentLastVideoPTS
        camera.videoInput?.markAsFinished()
        camera.micInput?.markAsFinished()
        finalizeGroup.enter()
        camera.writer.finishWriting { [self] in
            mediaQueue.async { [self] in
                if camera.writer.status == .completed {
                    // Publish whatever the camera leg managed to record, even
                    // while stopping — the file is finished (Story 41.3).
                    let published = publish(camera)
                    if !stopping, published {
                        var closed: [String: Any] = [
                            "event": "segmentClosed",
                            "index": camera.index,
                            "path": camera.path,
                            "bytes": onDiskBytes(atPath: camera.path),
                            "track": "camera",
                        ]
                        if let ptsStart { closed["ptsStart"] = ptsStart }
                        if let ptsEnd { closed["ptsEnd"] = ptsEnd }
                        emitEvent(closed)
                    }
                }
                finalizeGroup.leave()
            }
        }
    }

    /// The observed **on-disk** size of `path` in bytes (0 when unreadable).
    /// This — not an in-memory appended-byte tally — feeds the rotation
    /// trigger: fMP4 buffering makes appended counts run ahead of what a crash
    /// would actually preserve on disk.
    private func onDiskBytes(atPath path: String) -> UInt64 {
        let attributes = try? FileManager.default.attributesOfItem(atPath: path)
        return (attributes?[.size] as? NSNumber)?.uint64Value ?? 0
    }

    /// Publish a just-finalized segment under its FINAL name (Story 41.3,
    /// FR-133, AD-69) — on `mediaQueue`, immediately after `finishWriting`
    /// reported `.completed` and before anything is emitted about the segment.
    /// Returns whether the rename landed.
    ///
    /// Every caller must treat `false` as "this segment does not exist yet":
    /// no `segmentClosed`, because its `path` is the final one and announcing
    /// a file that is not there would put a name in the ledger that nothing
    /// can open. The bytes are untouched under the temporary name, the failure
    /// goes out on the non-fatal `warning` channel, and the session keeps
    /// recording — capture never degrades for a publication problem (NFR-34).
    /// Startup recovery finalises or discards what was left behind.
    private func publish(_ segment: SegmentWriter) -> Bool {
        do {
            try publishSegment(from: segment.writePath, to: segment.path)
            return true
        } catch let error as SegmentPublishError {
            emitEvent([
                "event": "warning",
                "code": SegmentPublishError.warningCode,
                "message": error.warningMessage,
            ])
            return false
        } catch {
            emitEvent([
                "event": "warning",
                "code": SegmentPublishError.warningCode,
                "message": "could not publish a finished segment: \(String(describing: error))",
            ])
            return false
        }
    }

    /// Perform one gapless dual-writer handover at `keyframePTS` (Story 17.1),
    /// on `mediaQueue`: emit `rotating`, start the next writer anchored at the
    /// cut frame's PTS (the same host-clock timeline — continuous across the
    /// cut), append the cut keyframe to it, and finalize the retired writer
    /// asynchronously. `segmentClosed{index,path,bytes,track}` + `recording`
    /// follow from the retired writer's finalize completion, so the host sees
    /// the bracket strictly in order. Any failure surfaces as a single `error`
    /// line and a clean exit (the sidecar invariant).
    private func rotate(
        at keyframePTS: CMTime, keyframe sampleBuffer: CMSampleBuffer, retiring: SegmentWriter
    ) {
        rotationInFlight = true
        emitEvent(["event": "state", "state": "rotating"])

        let next: SegmentWriter
        do {
            next = try makeSegmentWriter(
                path: nextSegmentPath(from: retiring.path), index: retiring.index + 1)
        } catch {
            emitEvent([
                "event": "error",
                "message": "segment rotation failed: \(String(describing: error))",
            ])
            exit(0)
        }

        // The retiring segment's host-clock video PTS bounds (Story 17.4,
        // NFR-22): everything it accumulated BEFORE this cut. Read here — the
        // muxer rebases each file's own timeline to 0, so the original
        // capture-clock bounds exist only in this process, at this moment. The
        // cut keyframe goes to writer B below, so the NEW segment's first PTS
        // is exactly `keyframePTS`.
        let retiringPTSStart = segmentFirstVideoPTS
        let retiringPTSEnd = segmentLastVideoPTS

        // Hand over: writer B opens at the cut keyframe's PTS and takes this
        // keyframe and everything after it; A gets nothing more. Audio has no
        // keyframes — it simply follows `current`, splitting at the same
        // handover boundary (a boundary sample kept whole on one side is
        // within the one-frame tolerance; the writer trims pre-session
        // samples).
        next.writer.startSession(atSourceTime: keyframePTS)
        current = next
        segmentStartPTS = keyframePTS
        segmentHasVideo = false
        segmentFirstVideoPTS = nil
        segmentLastVideoPTS = nil
        // The cut keyframe MUST land in writer B, or the new segment would start
        // on a non-keyframe and be non-self-decodable (breaking the gapless /
        // independently-playable invariant, AD-37). A freshly `startWriting`+
        // `startSession`'d real-time input is ready immediately; if it somehow is
        // not, fail loudly rather than silently produce a corrupt segment.
        guard next.videoInput?.isReadyForMoreMediaData == true else {
            emitEvent([
                "event": "error",
                "message": "rotation writer was not ready for the cut keyframe",
            ])
            exit(0)
        }
        next.videoInput?.append(sampleBuffer)
        segmentHasVideo = true
        // The new segment opens on the cut keyframe: its first AND (so far)
        // last appended video PTS is the cut PTS itself. A non-numeric cut
        // PTS leaves the bounds nil (reported as null) rather than seeding a
        // NaN that would later break the segment's JSON event line.
        segmentFirstVideoPTS = keyframePTS.isNumeric ? keyframePTS.seconds : nil
        segmentLastVideoPTS = segmentFirstVideoPTS

        // Story 20.1 (FR-70): cut the camera writer at the SAME keyframe PTS
        // in the same critical section — the screen is the rotation master;
        // same-index screen/camera segments share this one boundary.
        rotateCameraAtScreenBoundary(keyframePTS: keyframePTS, nextIndex: retiring.index + 1)

        // Close the retiring writer's media timeline EXPLICITLY at the cut
        // (Story 20.5 soak fix). Without `endSession` a rotation after an idle
        // tail — SCK delivers no frames while the screen is static, so the
        // retiring writer's last sample can be tens of seconds older than the
        // cut — fails `finishWriting` with -11800/-16341 (the fragmented
        // writer cannot infer a session end across the sample gap). The stop
        // path never hit this because `stopCapture` quiesces delivery first.
        retiring.writer.endSession(atSourceTime: keyframePTS)
        retiring.videoInput?.markAsFinished()
        retiring.audioInput?.markAsFinished()
        retiring.micInput?.markAsFinished()
        finalizeGroup.enter()
        retiring.writer.finishWriting { [self] in
            mediaQueue.async { [self] in
                guard retiring.writer.status == .completed else {
                    // TEMP-DIAG (20.5 soak debugging): persist the FULL failure
                    // context beside the segment — the UI banner truncates it.
                    let diag = """
                        status=\(retiring.writer.status.rawValue)
                        error=\(retiring.writer.error.map(String.init(describing:)) ?? "nil")
                        segment=\(retiring.path)
                        """
                    try? diag.write(
                        toFile: (retiring.path as NSString).deletingLastPathComponent
                            + "/finalize-error.txt",
                        atomically: true, encoding: .utf8)
                    emitEvent([
                        "event": "error",
                        "message":
                            "segment finalize failed: \(retiring.writer.error.map(String.init(describing:)) ?? "unknown")",
                    ])
                    exit(0)
                }
                rotationInFlight = false
                // The `moov` is written, so these bytes are final: take the
                // final name before a single line mentions the segment (Story
                // 41.3). A failed rename leaves the file under its temporary
                // name, warns, and skips only the announcement.
                let published = publish(retiring)
                // While stopping, the host is in `Stopping` — a segmentClosed
                // or `recording` line now would be an illegal transition; the
                // stop path owns all remaining signalling (`finalized`).
                if !stopping {
                    if published {
                        // Additive `ptsStart`/`ptsEnd` (Story 17.4, NFR-22):
                        // the retiring segment's original capture-clock video
                        // bounds. A rotation only ever retires a segment that
                        // appended video (the policy never cuts a first
                        // frame), so the bounds are present in practice; the
                        // host parser reads them best-effort either way.
                        var closed: [String: Any] = [
                            "event": "segmentClosed",
                            "index": retiring.index,
                            "path": retiring.path,
                            "bytes": onDiskBytes(atPath: retiring.path),
                            "track": "screen",
                        ]
                        if let retiringPTSStart { closed["ptsStart"] = retiringPTSStart }
                        if let retiringPTSEnd { closed["ptsEnd"] = retiringPTSEnd }
                        emitEvent(closed)
                    }
                    // The bracket closes either way: segment N+1 is already
                    // recording, and a host stuck in `rotating` because a
                    // rename failed would be a session that never ends.
                    emitEvent(["event": "state", "state": "recording", "path": next.path])
                }
                finalizeGroup.leave()
            }
        }
    }

    /// Stop cleanly: emit `stopping`, stop the stream, finish the current
    /// writer (which finalizes its `moov` — an ordinary playable `.mov`), wait
    /// for any in-flight retired-writer finalize, emit `finalized`, and exit.
    /// Later samples are dropped via `stopping`.
    ///
    /// **Idempotent by latch**, because the host has two ways to ask: an explicit
    /// `stop` request and then EOF on stdin when it closes the pipe behind it
    /// (`main.swift`'s EOF branch calls this too). A second entry used to reach
    /// `finishWriting` on a writer whose first finalize was still in flight,
    /// which AVFoundation answers with an uncatchable
    /// `NSInternalInconsistencyException` — the sidecar aborted at the end of an
    /// otherwise perfect recording. Only a mic-only session could show it: every
    /// other shape returned early at the `guard let stream` above it.
    func stop() {
        guard !stopRequested else { return }
        stopRequested = true
        emitEvent(["event": "state", "state": "stopping"])
        // Story 19.4: a device removal during teardown must not fire the
        // mic-loss path into a winding-down engine (the `stopping` flag also
        // guards, but removal is cheap and final).
        for token in micObservers {
            NotificationCenter.default.removeObserver(token)
        }
        micObservers.removeAll()
        if let token = micSessionRuntimeObserver {
            NotificationCenter.default.removeObserver(token)
            micSessionRuntimeObserver = nil
        }
        if let micSession {
            // Story 19.3: wind down the 13–14 mic session off the media queue
            // (`stopRunning` blocks, and its output delivers on `mediaQueue` —
            // stopping from there could deadlock on an in-flight callback).
            // Late mic samples are dropped by the `stopping` flag either way.
            DispatchQueue.global(qos: .userInitiated).async {
                micSession.stopRunning()
            }
            // Story 19.4 (closes the 19.3 deferred gap): drop the handle so no
            // later path can touch a wound-down session.
            self.micSession = nil
        }
        // Story 22.7: stop and dispose the voice-processing unit and remove its
        // default-output-device listener, so no realtime callback and no
        // hardware notification can fire into a winding-down engine.
        if let voiceProcessingMic {
            voiceProcessingMic.stop()
            self.voiceProcessingMic = nil
        }
        // Story 20.1: the camera teardown mirrors the mic's — observers gone
        // first (a removal during teardown must not fire the camera-loss path
        // into a winding-down engine), then the session wound down off the
        // media queue. Late camera samples are dropped by `stopping`.
        for token in cameraObservers {
            NotificationCenter.default.removeObserver(token)
        }
        cameraObservers.removeAll()
        if let token = cameraSessionRuntimeObserver {
            NotificationCenter.default.removeObserver(token)
            cameraSessionRuntimeObserver = nil
        }
        if let cameraSession {
            DispatchQueue.global(qos: .userInitiated).async {
                cameraSession.stopRunning()
            }
            self.cameraSession = nil
        }
        // Late samples are dropped from here on, and the two repeating timers
        // have nothing left to do. Enqueued BEFORE the finalize below on the
        // same serial queue, so both stop paths — with an SCStream and without
        // one — see `stopping` set before anything finalizes.
        mediaQueue.async {
            self.tellSilentSoFar()
            self.stopping = true
            // Story 19.4: the silence-fill has nothing more to pad.
            self.silenceTimer?.cancel()
            self.silenceTimer = nil
            // Story 20.5: the idle heartbeat has nothing more to keep warm.
            self.heartbeatTimer?.cancel()
            self.heartbeatTimer = nil
            // Nor the mic watchdog anything to watch.
            self.micWatchdogTimer?.cancel()
            self.micWatchdogTimer = nil
        }
        guard let stream else {
            // NO SCStream: either the stop arrived before capture ever started,
            // or this is a microphone-only audio-only session (Story 21.3),
            // which never builds one — the mic `AVCaptureSession` or the 22.7
            // voice-processing unit is the whole capture. Treating both as
            // "nothing to finalize" reported a bogus `error` after a perfectly
            // good recording AND abandoned the writer without its final `moov`,
            // on every mic-only session there has ever been. `finishAndExit`
            // already tells the two apart: it needs `sessionStarted` and a
            // writer still `.writing`, and emits the honest
            // "no frames were captured before stop" when neither holds.
            mediaQueue.async { self.finishAndExit() }
            return
        }
        stream.stopCapture { _ in
            // A stop error is irrelevant here — finalize whatever was written.
            self.mediaQueue.async { self.finishAndExit() }
        }
    }

    /// Finish the current writer on `mediaQueue` and exit once every segment's
    /// finalize has completed. The FINAL segment intentionally emits no
    /// `segmentClosed` — while the host is Stopping that would be an illegal
    /// transition; `finalized` is its closure signal (Story 17.1 contract). No
    /// frames captured → an honest error (an empty writer cannot produce a
    /// playable file).
    private func finishAndExit() {
        guard let current, sessionStarted, current.writer.status == .writing else {
            self.current?.writer.cancelWriting()
            // Story 20.1: the screen never anchored, so the camera never
            // appended either — cancel its empty writer and drop the file so
            // a no-frames stop leaves no orphan `camera-0000.mov` behind.
            if let camera = currentCamera {
                currentCamera = nil
                camera.writer.cancelWriting()
                try? FileManager.default.removeItem(atPath: camera.writePath)
            }
            emitEvent([
                "event": "error",
                "message": "no frames were captured before stop",
            ])
            exit(0)
        }
        // Story 20.1: finalize the camera's FINAL segment alongside the
        // screen's — like the screen's final segment it emits no
        // `segmentClosed` (the host is Stopping; the terminal disk reconcile
        // lists it with honest null bounds). A camera writer without a REAL
        // appended frame (anchored at the boundary or not) is cancelled and
        // its file dropped instead — never finalized into a zero-frame file.
        // A camera already finalized early (loss) left `currentCamera` nil —
        // nothing to do.
        if let camera = currentCamera {
            currentCamera = nil
            if cameraSessionStarted, camera.writer.status == .writing,
                cameraSegmentHasVideo
            {
                camera.videoInput?.markAsFinished()
                camera.micInput?.markAsFinished()
                finalizeGroup.enter()
                camera.writer.finishWriting { [self] in
                    mediaQueue.async { [self] in
                        // No `segmentClosed` for a final segment (the host is
                        // Stopping), but it still has to take its final name —
                        // the terminal disk reconcile only sees published
                        // files (Story 41.3).
                        if camera.writer.status == .completed { _ = publish(camera) }
                        finalizeGroup.leave()
                    }
                }
            } else {
                camera.writer.cancelWriting()
                try? FileManager.default.removeItem(atPath: camera.writePath)
            }
        }
        current.videoInput?.markAsFinished()
        current.audioInput?.markAsFinished()
        current.micInput?.markAsFinished()
        finalizeGroup.enter()
        current.writer.finishWriting { self.finalizeGroup.leave() }
        // Wait for the final writer AND any still-running retired-writer
        // finalize before reporting — `exit` must never abandon a segment
        // mid-`moov`.
        finalizeGroup.notify(queue: mediaQueue) { [self] in
            if current.writer.status == .completed {
                // The final segment gets no `segmentClosed` — `finalized` is
                // its closure signal — so this rename is the only thing that
                // ever gives it its real name (Story 41.3). A failure warns
                // and leaves the bytes under the temporary one for recovery;
                // the session still finalized, because it did.
                _ = publish(current)
                emitEvent(["event": "state", "state": "finalized"])
            } else {
                emitEvent([
                    "event": "error",
                    "message":
                        "finalize failed: \(current.writer.error.map(String.init(describing:)) ?? "unknown")",
                ])
            }
            exit(0)
        }
    }

    /// The shared video ingest path (real SCK frames AND heartbeat re-appends):
    /// the rotation decision at every frame, the append, and the per-segment
    /// PTS-bound bookkeeping. Runs on `mediaQueue`.
    ///
    /// SCStream delivers raw (unencoded) frames, so every complete frame is a
    /// valid keyframe cut point: the next writer's H.264 encoder opens its
    /// stream with an IDR keyframe, making the new segment self-decodable from
    /// sample one — hence `isKeyframe: true` in the policy check.
    private func ingestVideoFrame(
        _ sampleBuffer: CMSampleBuffer, pts: CMTime, into current: SegmentWriter
    ) {
        // Monotonic guard (Story 20.5): heartbeat PTSes are advanced by wall
        // deltas while real SCK frames carry capture-clock stamps — a real
        // frame delivered one frame-lag late can land marginally BEHIND the
        // last heartbeat. A non-increasing PTS poisons the muxer; drop the
        // sample instead (the heartbeat already carried the timeline forward,
        // and `lastVideoFrame` was refreshed above so the next heartbeat shows
        // the new content).
        if lastVideoPTS.isValid, CMTimeCompare(pts, lastVideoPTS) <= 0 {
            return
        }
        if !rotationInFlight {
            let elapsed = CMTimeSubtract(pts, segmentStartPTS).seconds
            if policy.shouldRotate(
                observedBytes: onDiskBytes(atPath: current.writePath),
                elapsedSeconds: elapsed.isFinite ? elapsed : 0,
                isKeyframe: true,
                isFirstFrameOfSegment: !segmentHasVideo)
            {
                rotate(at: pts, keyframe: sampleBuffer, retiring: current)
                return
            }
        }
        if current.videoInput?.isReadyForMoreMediaData == true {
            current.videoInput?.append(sampleBuffer)
            segmentHasVideo = true
            lastVideoAppendUptime = ProcessInfo.processInfo.systemUptime
            lastVideoPTS = pts
            // Track the segment's appended-video PTS bounds in original
            // capture-clock seconds (Story 17.4, NFR-22) — the muxer is
            // about to rebase the file timeline, so this is the only
            // moment the host-clock bounds can be observed. Only a numeric
            // PTS is recorded: a non-numeric CMTime's `.seconds` is NaN,
            // and a NaN in the `segmentClosed` payload would make
            // JSONSerialization throw and silently drop the whole event
            // line (index and all), not just the bound.
            if pts.isNumeric {
                let seconds = pts.seconds
                if segmentFirstVideoPTS == nil { segmentFirstVideoPTS = seconds }
                segmentLastVideoPTS = seconds
            }
        }
    }

    /// One idle-heartbeat tick (Story 20.5 soak fix), on `mediaQueue`: when no
    /// video frame arrived within a frame period (static screen — SCK delivers
    /// nothing), re-append the last complete frame with a fresh host-clock PTS.
    ///
    /// The heartbeat MUST keep the writer wall-clock-DENSE, not merely alive:
    /// on macOS 26 the fragmented (`movieFragmentInterval`) writer is
    /// permanently poisoned by wall-clock-slow sample delivery — a later
    /// `finishWriting` fails -11800/-16341 even after healthy traffic resumes.
    /// Empirically bisected (Story 20.5): sparse-PTS-delivered-fast is fine,
    /// paced 1–5 fps delivery is fatal, dense ~30 fps is healthy; without
    /// fragments the failure vanishes. Full-rate re-appends also keep
    /// fragments flushing through idle (a mid-idle kill loses at most one
    /// fragment, AD-37) and give every duration-cap rotation a fresh sample
    /// to cut against. Runs the SAME ingest path as a real frame, so the
    /// rotation policy fires on heartbeats too.
    private func heartbeatTick() {
        guard !stopping, sessionStarted, let current, let frame = lastVideoFrame else { return }
        let now = ProcessInfo.processInfo.systemUptime
        let sinceLast = now - lastVideoAppendUptime
        guard sinceLast >= Self.heartbeatInterval else { return }
        // Advance the PTS by the true wall gap on the same clock basis the
        // stream's own PTSes use (host uptime), staying monotonic.
        let pts = CMTimeAdd(
            lastVideoPTS, CMTime(seconds: sinceLast, preferredTimescale: 1_000_000_000))
        var timing = CMSampleTimingInfo(
            duration: .invalid, presentationTimeStamp: pts, decodeTimeStamp: .invalid)
        var retimed: CMSampleBuffer?
        guard
            CMSampleBufferCreateCopyWithNewTiming(
                allocator: kCFAllocatorDefault, sampleBuffer: frame, sampleTimingEntryCount: 1,
                sampleTimingArray: &timing, sampleBufferOut: &retimed) == noErr,
            let retimed
        else { return }
        ingestVideoFrame(retimed, pts: pts, into: current)
    }

    // MARK: - SCStreamOutput (on mediaQueue)

    func stream(
        _ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard sampleBuffer.isValid, !stopping, let current else { return }
        if type == .audio, isDigitalSilence(sampleBuffer) == false {
            lastComputerSoundUptime = ProcessInfo.processInfo.systemUptime
        }
        switch type {
        case .screen:
            // Only complete frames carry image data (idle/suspended frames do not).
            guard
                let attachments = CMSampleBufferGetSampleAttachmentsArray(
                    sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
                let statusRaw = attachments.first?[.status] as? Int,
                statusRaw == SCFrameStatus.complete.rawValue
            else { return }
            let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
            // Anchor the writer session at the first complete video frame's PTS
            // so video and audio share one host-clock timeline (NFR-22 seed).
            if !sessionStarted {
                current.writer.startSession(atSourceTime: pts)
                sessionStarted = true
                segmentStartPTS = pts
                // The write-once session anchor: the camera's segment-0
                // boundary (`segmentStartPTS` holds the same value now but is
                // rebased on every rotation, so the camera reads this field).
                sessionAnchorPTS = pts
            }
            // Remember the frame for the idle heartbeat (Story 20.5 soak fix):
            // a static screen makes SCK stop delivering, and a starved writer
            // neither flushes fragments (crash-safety hole — a kill would lose
            // the whole idle stretch, not one fragment) nor survives a rotation
            // finalize (-11800/-16341). The heartbeat re-appends this frame.
            lastVideoFrame = sampleBuffer
            ingestVideoFrame(sampleBuffer, pts: pts, into: current)
        case .audio:
            // Story 21.3: in an audio-only session the AUDIO stream anchors the
            // writer session and drives the byte/duration rotation (there are
            // no video samples at all). In a video session, audio before the
            // video anchor is still dropped (the anchor stays video).
            if audioOnly {
                ingestAudioOnlySample(sampleBuffer, into: current)
                return
            }
            guard sessionStarted, let audioInput = current.audioInput,
                audioInput.isReadyForMoreMediaData
            else {
                return
            }
            audioInput.append(sampleBuffer)
        default:
            // `.microphone` (macOS 15+, Story 19.3) rides the same SCStream —
            // route it to the current segment's own mic track, unless a
            // fallback has retired it (`micRidesStream`). Any other future
            // output type is dropped.
            if #available(macOS 15.0, *), type == .microphone, micRidesStream {
                appendMicSample(sampleBuffer)
            }
        }
    }

    // MARK: - SCStreamDelegate

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        // The OS tore the stream down (display unplugged, session revoked…):
        // surface honestly and salvage nothing here (recovery is Story 17.3).
        // Deliberately fatal ONLY for whole-stream loss (Story 19.4): a
        // mic-only fault never routes here — it takes the non-fatal
        // `handleMicLost` warning path instead.
        emitEvent([
            "event": "error",
            "message": "capture stopped: \(String(describing: error))",
        ])
        exit(0)
    }
}
