/**
 * The live recording-session hook (Story 16.6, FR-68/FR-69/FR-71, UX-DR30).
 *
 * Drives the walking-skeleton capture cycle from the Recording view: `start()`
 * fires the Rust `recording_start` command (which spawns the capture sidecar and
 * resolves the initial snapshot), then a 1 s poll of `recording_status` keeps
 * the {@link RecordingStatusVm} snapshot current while the session is live
 * (preflight / recording / rotating / stopping). The poll stops on a terminal
 * state (finalized / recovered / failed) — the terminal snapshot stays rendered
 * (the honest outcome, including a failure message) until the next start.
 *
 * The ticking elapsed line is client-computed on a 1 s interval from the session's
 * clock — what is recorded, a pause left out — or, while Rust reports none, from
 * `startedAtEpochMs`: a slow poll never freezes the clock.
 *
 * Error-safe by design: a failed `start()` surfaces as a failed snapshot (never
 * a crash); a failed poll keeps the previous snapshot (transient IPC noise must
 * not flicker the UI back to idle mid-recording) and is only logged; a failed
 * stop or dismiss the person asked for is said.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { logFailure, sayFailure } from "@/lib/failure";
import { viewIsThere } from "@/lib/go-to-view";
import type {
  RecordingNoteLink,
  RecordingStartedVm,
  RecordingStatusVm,
  RecordingSummaryVm,
  RecordingTargetVm,
} from "@/lib/ipc/client";
import {
  recordingAcknowledge,
  recordingQuietAlarm,
  recordingStart,
  recordingStatus,
  recordingStop,
} from "@/lib/ipc/client";
import type { RecordingMetaWire } from "@/lib/stores/recording-meta";

/** How often a session that is still starting is looked for. */
const STARTING_LOOK_MS = 500;

/** The states with a session worth polling (anything non-terminal, non-idle). */
const LIVE_STATES: ReadonlyArray<RecordingStatusVm["state"]> = [
  "preflight",
  "recording",
  "rotating",
  "stopping",
];

/** The honest boot snapshot (no session yet). */
export const IDLE_RECORDING_STATUS: RecordingStatusVm = Object.freeze({
  state: "idle",
  segmentsClosed: 0,
  startedAtEpochMs: null,
  outputPath: null,
  error: null,
  // The sticky, non-fatal session warning (Story 19.4): none before a session.
  warning: null,
  // Read-time byte figures + session-captured cap (Story 18.3): zero with no
  // session; the enriched Rust snapshot fills them while one is live.
  onDiskBytes: 0,
  currentSegmentBytes: 0,
  segmentCapMb: 0,
  // The durability floor (Story 41.6): nothing recorded yet, so nothing beyond
  // this Mac is promised. The live snapshot carries the engine's reading.
  // `as const` because `Object.freeze` would otherwise widen the state to
  // `string` and lose the union the VM declares.
  durability: { state: "local", detail: null } as const,
});

/** Whether a snapshot represents a live (pollable, stoppable) session. */
export function isLiveRecording(status: RecordingStatusVm): boolean {
  return LIVE_STATES.includes(status.state);
}

/**
 * How much of the session is recorded at `now`, its pauses left out: `null` before capture
 * began. A snapshot without a clock counts from its start.
 */
export function recordedMsAt(status: RecordingStatusVm, now: number): number | null {
  const { clock, startedAtEpochMs } = status;
  if (clock !== undefined) {
    const { recordedMs, runningSinceEpochMs: since } = clock;
    return recordedMs + (since === null ? 0 : Math.max(0, now - since));
  }
  return startedAtEpochMs === null ? null : now - Number(startedAtEpochMs);
}

/** What shows the session now, each with how it takes a snapshot. */
const shown = new Set<(status: RecordingStatusVm) => void>();

/**
 * What Rust says of the session, told to whatever shows it. While none runs it asks nobody, so one that was
 * asked for elsewhere and failed before it could be seen would never be said in an open Recording view.
 */
export function tellRecordingSession(status: RecordingStatusVm): void {
  for (const take of shown) take(status);
}

/** Format elapsed milliseconds as `H:MM:SS` / `M:SS` (mono elapsed line, UX-DR30). */
export function formatElapsed(elapsedMs: number): string {
  const totalSeconds = Math.max(0, Math.floor(elapsedMs / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  const two = (n: number) => String(n).padStart(2, "0");
  return hours > 0 ? `${hours}:${two(minutes)}:${two(seconds)}` : `${minutes}:${two(seconds)}`;
}

/**
 * Where the current session moved to, if it was renamed (Story 40.4).
 *
 * Module level, deliberately: `recording_retitle` moves the folder on disk but
 * does NOT update the Rust session snapshot, so `recording_status` keeps
 * reporting the folder the session was at when it finalized. The Recording pane
 * is unmounted outright on every primary-view switch, so per-mount state cannot
 * carry the correction across the remount that re-adopts that stale snapshot —
 * the card would paint a folder that no longer exists and Reveal in Finder
 * would open nothing. The same reasoning the Restart path documents: what must
 * survive a view remount lives outside the hook.
 *
 * This is not invented state. `to` is the `RecordingSummaryVm` the rename
 * command itself resolved, and the projection is keyed on exact path equality,
 * so it becomes a no-op the moment Rust reports the post-rename path itself.
 */
let sessionMove: { from: string; to: RecordingSummaryVm } | null = null;

/** Drop the recorded move — a new session's folder is its own (and tests need a
 * clean module between cases). */
export function clearRecordingSessionMove(): void {
  sessionMove = null;
}

export interface UseRecordingSession {
  /** The latest session snapshot (the idle default until a session exists). */
  status: RecordingStatusVm;
  /** Every folder the current session is known by: its live `outputPath` plus,
   * after a rename, the folder it moved AWAY from. A disk listing scanned
   * before the rename still carries that older path, and a surface that would
   * otherwise de-duplicate on `outputPath` alone must recognise it as the same
   * session rather than render it twice (Story 40.4). Empty while idle. */
  sessionFolders: readonly string[];
  /** The ticking `H:MM:SS` elapsed line, or `null` before capture starts. */
  elapsed: string | null;
  /** Start the session for the selected capture target (Story 19.1) — a display
   * or an application; omit for the main-display default (no-op while live) —
   * the Audio card's system-audio toggle (Story 19.2); omit for the
   * default-on path — the Audio card's mic selection (Story 19.3); omit
   * for the mic-off default (`micDeviceId` null = system default input) —
   * and the Webcam card's camera selection (Story 20.1); omit for the
   * camera-off default (`cameraDeviceId` null = system default camera).
   * `note` links the session to the note whose record block started it.
   * Resolves the session when Rust started it, `null` when it refused, or
   * when the Recording view is hidden, which is said. */
  start: (
    target?: RecordingTargetVm,
    systemAudio?: boolean,
    micEnabled?: boolean,
    micDeviceId?: string | null,
    cameraEnabled?: boolean,
    cameraDeviceId?: string | null,
    meta?: RecordingMetaWire,
    note?: RecordingNoteLink,
  ) => Promise<RecordingStartedVm | null>;
  /** Request the graceful stop-and-finalize (idempotent). */
  stop: () => Promise<void>;
  /** Acknowledge (dismiss) a terminal session's outcome via
   * `recording_acknowledge` (Story 18.4): Rust clears a terminal slot back to
   * idle (error/warning dropped — the tray hold releases too) and the returned
   * snapshot is adopted; a live session is a Rust-side no-op. */
  acknowledge: () => Promise<void>;
  /** Go on without the microphone that is silent: its alarm is quiet from here on. */
  quietAlarm: () => Promise<void>;
  /** Adopt the summary a rename resolved (Story 40.4): the session is now at
   * `summary.sessionFolder`, so the snapshot's `outputPath` — and every later
   * snapshot that still names the folder it left — points there instead. The
   * card that performed the rename hands this up; without it the move would
   * live only in that card and die with the next pane unmount. */
  adoptRetitled: (summary: RecordingSummaryVm) => void;
}

/**
 * The recording session. `idlePollMs`: ask this often while none runs, too. `watched` is whether
 * anybody looks: while not, only the first question is asked, and one at once when somebody does.
 */
export function useRecordingSession(idlePollMs?: number, watched = true): UseRecordingSession {
  const [status, setStatus] = useState<RecordingStatusVm>(IDLE_RECORDING_STATUS);
  const [elapsed, setElapsed] = useState<string | null>(null);
  const mounted = useRef(true);
  // Mirrors the rendered `outputPath` so `adoptRetitled` can key the move off
  // the folder the session is at RIGHT NOW without re-creating itself (and the
  // callbacks that close over it) on every snapshot.
  const outputPathRef = useRef<string | null>(null);
  outputPathRef.current = status.outputPath;

  // Adopt a Rust snapshot, re-pointed onto the post-rename folder whenever it
  // still names the one the session moved away from (see `sessionMove`).
  const adopt = useCallback((vm: RecordingStatusVm) => {
    if (!mounted.current) {
      return;
    }
    setStatus(
      sessionMove !== null && vm.outputPath === sessionMove.from
        ? { ...vm, outputPath: sessionMove.to.sessionFolder }
        : vm,
    );
  }, []);

  useEffect(() => {
    shown.add(adopt);
    return () => {
      shown.delete(adopt);
    };
  }, [adopt]);

  // On mount, adopt whatever session already exists (the view may have been
  // closed and reopened mid-recording — the session lives in Rust, not here).
  useEffect(() => {
    mounted.current = true;
    void recordingStatus()
      .then(adopt)
      // No runtime / early boot: keep the idle default.
      .catch(logFailure("recording.status"));
    return () => {
      mounted.current = false;
    };
  }, [adopt]);

  // Poll while live: 1 s cadence, stopped on any terminal state. A failed poll
  // keeps the previous snapshot (never flickers to idle mid-recording).
  //
  // One call in flight at a time. The interval fires whether or not the
  // previous `recordingStatus()` has answered, and on the field machine the
  // read behind it took up to a minute while a recording was writing to the
  // same USB volume — every tick queued another one behind it, and each was a
  // full-tree walk of the sync folder (Epic 70, F-scan-2). A tick that finds
  // one pending simply skips; the next one after the answer asks again.
  const live = isLiveRecording(status);
  const pollInFlight = useRef(false);
  const pollMs = live ? 1000 : idlePollMs;
  const unwatched = useRef(false);
  useEffect(() => {
    if (!watched) {
      unwatched.current = true;
      return;
    }
    const ask = () => {
      if (pollInFlight.current) {
        return;
      }
      pollInFlight.current = true;
      void recordingStatus()
        .then(adopt)
        .catch(logFailure("recording.status"))
        .finally(() => {
          pollInFlight.current = false;
        });
    };
    if (unwatched.current) {
      unwatched.current = false;
      ask();
    }
    if (pollMs === undefined) {
      return;
    }
    const interval = setInterval(ask, pollMs);
    return () => {
      clearInterval(interval);
    };
  }, [pollMs, watched, adopt]);

  // The ticking elapsed line, client-computed from the host's clock. Each snapshot starts it
  // anew, so a pause stands still at once and a slow poll leaves it ticking.
  useEffect(() => {
    const tick = () => {
      const recorded = recordedMsAt(status, Date.now());
      setElapsed(recorded === null ? null : formatElapsed(recorded));
    };
    tick();
    if (!live || !watched) {
      return;
    }
    const interval = setInterval(tick, 1000);
    return () => {
      clearInterval(interval);
    };
  }, [status, live, watched]);

  const start = useCallback(
    async (
      target?: RecordingTargetVm,
      systemAudio?: boolean,
      micEnabled?: boolean,
      micDeviceId?: string | null,
      cameraEnabled?: boolean,
      cameraDeviceId?: string | null,
      meta?: RecordingMetaWire,
      note?: RecordingNoteLink,
    ) => {
      if (!viewIsThere("recording")) {
        return null;
      }
      // A new session owns its own folder — the previous session's rename is
      // no longer anything a snapshot needs projecting through.
      sessionMove = null;
      // Rust answers once the capture has begun, which may take a while. The session is
      // there before that, starting, and can be stopped: its status is looked for beside.
      let answered = false;
      const starting = setInterval(() => {
        if (pollInFlight.current) return;
        pollInFlight.current = true;
        void recordingStatus()
          .then((vm) => {
            if (!answered && isLiveRecording(vm)) adopt(vm);
          })
          .catch(logFailure("recording.status"))
          .finally(() => {
            pollInFlight.current = false;
          });
      }, STARTING_LOOK_MS);
      try {
        const vm = await recordingStart(
          target,
          systemAudio,
          micEnabled,
          micDeviceId,
          cameraEnabled,
          cameraDeviceId,
          meta,
          // Only a start from a note carries one, so every other start is
          // the call it always was.
          ...((note === undefined ? [] : [note]) as [] | [RecordingNoteLink]),
        );
        if (mounted.current) {
          setStatus(vm);
        }
        return vm;
      } catch (raw) {
        logFailure("recording.start")(raw);
        // An honest failed snapshot — never a crash, never a silent no-op.
        if (mounted.current) {
          const message =
            typeof raw === "object" && raw !== null && "message" in raw
              ? String((raw as { message: unknown }).message)
              : "could not start the recording";
          setStatus({
            ...IDLE_RECORDING_STATUS,
            state: "failed",
            error: message,
          });
        }
        return null;
      } finally {
        answered = true;
        clearInterval(starting);
      }
    },
    [adopt],
  );

  const stop = useCallback(async () => {
    // The outcome arrives through the poll (stopping → finalized); a refused
    // stop leaves the recording running, which the person has to hear.
    await recordingStop().catch(
      sayFailure("recording.stop", "keeper couldn't stop the recording."),
    );
  }, []);

  // Dismiss a terminal outcome (Story 18.4): Rust owns the clear (terminal →
  // idle; live → no-op) and the returned authoritative snapshot is adopted. A
  // failed IPC round-trip keeps the current snapshot — never an invented reset.
  const acknowledge = useCallback(async () => {
    try {
      const vm = await recordingAcknowledge();
      if (mounted.current) {
        setStatus(vm);
      }
    } catch (error) {
      // Keep the honest failed snapshot; the user can retry.
      sayFailure("recording.acknowledge", "keeper couldn't dismiss the recording outcome.")(error);
    }
  }, []);

  // The person knows that the microphone is silent and records on without it.
  const quietAlarm = useCallback(async () => {
    try {
      const vm = await recordingQuietAlarm();
      if (mounted.current) {
        setStatus(vm);
      }
    } catch (error) {
      sayFailure("recording.quietAlarm", "keeper couldn't quiet the alarm.")(error);
    }
  }, []);

  const adoptRetitled = useCallback((summary: RecordingSummaryVm) => {
    const current = outputPathRef.current;
    // Nothing to correct when there is no session, or when Rust already reports
    // the folder the rename landed on.
    if (current === null || current === summary.sessionFolder) {
      return;
    }
    // Rust keeps reporting the folder the session finalized at, so a SECOND
    // rename must stay keyed on that original path — it is what the next
    // snapshot will name, not the intermediate folder we are moving off now.
    sessionMove = {
      from:
        sessionMove !== null && sessionMove.to.sessionFolder === current
          ? sessionMove.from
          : current,
      to: summary,
    };
    if (mounted.current) {
      setStatus((prev) => ({ ...prev, outputPath: summary.sessionFolder }));
    }
  }, []);

  const sessionFolders = useMemo(() => {
    const folders: string[] = [];
    if (status.outputPath !== null) {
      folders.push(status.outputPath);
    }
    if (sessionMove !== null && sessionMove.to.sessionFolder === status.outputPath) {
      folders.push(sessionMove.from);
    }
    return folders;
  }, [status.outputPath]);

  return { status, sessionFolders, elapsed, start, stop, acknowledge, quietAlarm, adoptRetitled };
}
