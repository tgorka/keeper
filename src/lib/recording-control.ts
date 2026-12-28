/**
 * Shared imperative recording control (Story 20.4, FR-48/FR-50).
 *
 * The single entry the palette verbs ("New Recording" / "Stop Recording") and
 * the global recording hotkey both route through, so the two reachability
 * surfaces provably behave identically. Start reads the SAME module-level
 * capture stores the Recording view's Start button and the banner's Restart
 * read imperatively (source target, system audio, mic, webcam) — the stores
 * outlive view remounts, so a palette/hotkey start can never silently revert a
 * chosen app/mic/webcam/display to the defaults. A capture source nobody has
 * answered yet this launch is left to Rust, which reads what this device last
 * chose (spec *Recording remembers which sources are on*).
 *
 * Error-safe by design: a failed start surfaces through the existing Story 18.4
 * loud-failure pipeline (Rust marks the session failed → tray error + native
 * notification), so rejections here are swallowed rather than crashing the
 * caller; stop is idempotent in Rust; toggle asks Rust for the authoritative
 * live state first (never a frontend guess).
 */
import { isLiveRecording } from "@/hooks/use-recording-session";
import { logFailure } from "@/lib/failure";
import { viewIsThere } from "@/lib/go-to-view";
import {
  type RecordingStatusVm,
  recordingStart,
  recordingStatus,
  recordingStop,
} from "@/lib/ipc/client";
import { type RecordingChoices, recordingChoices } from "@/lib/recording-choices";

/**
 * Start a recording session with the CURRENT capture selections, read
 * imperatively from the module-level stores at call time (the exact call shape
 * of the Recording view's Start button). Best-effort: a rejected start (e.g. a
 * permission-blocked pre-flight) is logged and swallowed — the 18.4 pipeline
 * has already surfaced it loudly; this caller never crashes. Where Recording is
 * hidden it says so and starts nothing: nobody could see it run.
 *
 * `choices` are those of the press that asked, where it was a while ago. Answers
 * the session it started, and nothing where it started none: `refused` hears why.
 * Rust refuses some starts before there is a session to mark as failed, and those
 * nobody else tells the person of.
 */
export async function startRecordingWithCurrentSelections(
  choices: RecordingChoices = recordingChoices(),
  refused?: (raw: unknown) => void,
): Promise<RecordingStatusVm | undefined> {
  if (!viewIsThere("recording")) {
    return;
  }
  try {
    // Which sources are on is a persisted answer since 2026-09-13 (spec
    // *Recording remembers which sources are on*). A palette verb or the global
    // hotkey can be the first thing that ever touches recording in a launch, so
    // a source nobody has answered yet is sent as `undefined` and decided in
    // Rust from what this device last chose — rather than blocking the start on
    // a read that may be slow or may never answer.
    const { target, on, microphone, camera } = choices;
    return await recordingStart(
      target,
      on.systemAudio,
      on.microphone,
      microphone,
      on.camera,
      camera,
    );
  } catch (error) {
    logFailure("recording.start")(error);
    console.warn("recording-control: start failed (surfaced via the loud-failure pipeline)", error);
    refused?.(error);
  }
}

/**
 * Request the graceful stop-and-finalize of the live session. Idempotent — Rust
 * treats a stop with no live session as a no-op, never an error; a transport
 * rejection is logged and swallowed.
 */
export async function stopRecording(): Promise<void> {
  try {
    await recordingStop();
  } catch (error) {
    logFailure("recording.stop")(error);
    console.warn("recording-control: stop failed", error);
  }
}

/**
 * Toggle capture from the global recording hotkey (Story 20.4): ask Rust for
 * the authoritative session snapshot, then stop a live session or start one
 * with the current selections. A failed status read (no Tauri host / early
 * boot) is a safe no-op — the toggle must never guess.
 */
export async function toggleRecording(): Promise<void> {
  let live: boolean;
  try {
    live = isLiveRecording(await recordingStatus());
  } catch (raw) {
    logFailure("recording.status")(raw);
    return;
  }
  if (live) {
    await stopRecording();
  } else {
    await startRecordingWithCurrentSelections();
  }
}
