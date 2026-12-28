/**
 * The in-app active-recording banner + segment meter (Story 18.3, Epic 18) — the
 * pinned, persistent twin of the menu-bar tray for when the user is looking at
 * the Recording view instead of the menu bar.
 *
 * A pure renderer of the Rust-owned {@link RecordingStatusVm} snapshot plus the
 * client-computed `elapsed` string: it never invents, estimates, or duplicates
 * recording state (size and cap come from the VM; elapsed is the hook's reused
 * `formatElapsed`). It renders **only** while the session is live
 * (preflight/recording/rotating/stopping) — any terminal/idle state renders
 * `null` (the pane's header carries those notes).
 *
 * The warning variant (Story 19.4): when `status.warning` is set (a sticky,
 * non-fatal session warning — e.g. a microphone hot-unplug), the left edge
 * turns amber and a persistent, non-dismissible warning line renders under the
 * live row. It never auto-clears — the Rust snapshot owns the slot (reset only
 * when a new session starts) and this stays a pure renderer of it.
 *
 * The alarm variant: while `status.alarm` stands and the person has not said that they know,
 * the live row carries a filled recording-red block that says what is being lost, by its name
 * and in the recorder's sentence, with the one press that quiets it. Amber was not seen: two
 * talks were recorded without the person's voice under an amber line. Once they know, the
 * amber line says it on.
 *
 * The error variant (Story 18.4 — the in-app leg of the loud-failure triad):
 * exactly when `state === "failed" && error !== null` the banner renders a
 * **filled** recording-red variant naming the honest reason (`role="alert"` —
 * announced assertively as a loss-risk event) with a destructive-outline
 * **Restart recording** action (replays the captured start params) and a
 * neutral **Dismiss** (→ `recording_acknowledge`). Recording-red stays on the
 * banner fill/edge and the steady dot only — never on the buttons, which keep
 * the destructive/neutral variants (the two reds stay distinct). Any other
 * terminal/idle state (or failed without an error) renders `null`.
 *
 * Chrome (live): a recording-red 3px left edge, a reduced-motion-aware record
 * dot, "Recording", a monospace `elapsed · segment · size` line, and a
 * destructive-styled Stop button (never recording-red — the two reds stay
 * distinct). Below sits the segment meter: a bar filling toward the
 * session-captured cap, captioned `segment N · used / cap MB`, hidden when the
 * cap is 0 (defensive — no NaN/∞ fraction).
 *
 * The durability line (Story 41.6, UX-DR48): one quiet line under the live row
 * naming what has happened to what is already recorded — "on this device" →
 * "committed" → "on the drive" — in the recorder's words, never git's. It is a
 * pure projection of the Rust-owned `status.durability`, which is the session's
 * never-regressing FLOOR: no high-water mark is kept here, because a second
 * floor in the UI would be a second source of truth about a promise only the
 * engine can keep. A push the remote refused reads "recorded, not pushed" with
 * the Rust-authored reason on the line itself (`title` + `sr-only`) — never a
 * toast, a modal, or a generic sync error, and never a stop.
 *
 * Accessibility: recording state is announced **assertively** via a dedicated
 * `sr-only` live region keyed on state + segment (so it fires on
 * start/stop/rotation, never once per second); the ticking mono line is kept out
 * of any live region. Stop/Restart/Dismiss are explicit focusable buttons —
 * `Esc` never stops or restarts a recording (no key handler exists here).
 */
import { MicOff, TriangleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { isLiveRecording } from "@/hooks/use-recording-session";
import { useReducedMotion } from "@/hooks/use-reduced-motion";
import type { RecordingDurabilityVm, RecordingStatusVm } from "@/lib/ipc/client";
import type { RecordingAlarmKind } from "@/lib/ipc/gen/RecordingAlarmKind";
import { bytesToWholeMb, formatSize } from "@/lib/recording-format";
import { cn } from "@/lib/utils";

/** The banner's Stop affordance label (recording voice; shared wording with the pane). */
export const BANNER_STOP_LABEL = "Stop";

/** The label shown on the Stop button while a graceful stop is in flight. */
export const BANNER_STOPPING_LABEL = "Stopping…";

/** The error variant's one-click restart label (Story 18.4, recording voice). */
export const BANNER_RESTART_LABEL = "Restart recording";

/** The error variant's dismiss (acknowledge) label (Story 18.4). */
export const BANNER_DISMISS_LABEL = "Dismiss";

/** What an alarm is called, by what is being lost. */
export const BANNER_ALARM_TITLES: Record<RecordingAlarmKind, string> = {
  micSilent: "Your voice is not being recorded",
  nothingHeard: "No sound is being recorded",
};

/** The press that says: I know, go on. */
export const BANNER_QUIET_LABEL = "Record without microphone";

/** What the amber line begins with once the person has said that. */
export const BANNER_QUIETED = "Recording without your microphone.";

/** Durability, plain folder or nothing committed yet: the bytes exist here and
 * nowhere else, and the line promises nothing further (Story 41.6). */
export const DURABILITY_LOCAL_LABEL = "on this device";

/** Durability, the segments are in a commit — local, cheap, already survived
 * the app. The recorder's word for it, not a repo's. */
export const DURABILITY_COMMITTED_LABEL = "committed";

/** Durability, the commit reached the remote: the thing the user actually asked
 * "would this survive?" about. Shared by `pushed` and `verified`. */
export const DURABILITY_PUSHED_LABEL = "on the drive";

/** Durability, a publication the remote refused (state stays `committed`): the
 * recording did not fail, its publication did, and the line says exactly that. */
export const DURABILITY_REJECTED_LABEL = "recorded, not pushed";

/** Test id for the one durability line. */
export const BANNER_DURABILITY_TESTID = "recording-durability";

/**
 * The one word for a session's durability floor, or `null` when there is no
 * honest word to print.
 *
 * `verified` reads the same as `pushed`: the extra certainty the engine has is
 * not a different promise to the person recording — the recording is on the
 * drive either way, and a fourth word would draw a distinction only git cares
 * about. `committed` carrying a reason is a refused publication rather than a
 * further step, so it reads "recorded, not pushed": the reason is the reason,
 * never the headline.
 */
export function durabilityLabel(durability: RecordingDurabilityVm): string | null {
  if (durability.state === "committed" && durability.detail !== null) {
    return DURABILITY_REJECTED_LABEL;
  }
  switch (durability.state) {
    case "local":
      return DURABILITY_LOCAL_LABEL;
    case "committed":
      return DURABILITY_COMMITTED_LABEL;
    case "pushed":
    case "verified":
      return DURABILITY_PUSHED_LABEL;
    default: {
      // Exhaustiveness guard: a new `RecordingDurabilityState` variant added
      // without a word above is a compile error, not a mislabelled promise.
      // Runtime-safe fallback: print nothing rather than guess a state.
      const _exhaustive: never = durability.state;
      void _exhaustive;
      return null;
    }
  }
}

export interface ActiveRecordingBannerProps {
  /** The live session snapshot (the enriched Rust-owned view model). */
  status: RecordingStatusVm;
  /** The ticking `H:MM:SS` / `M:SS` elapsed line (client-computed), or `null`. */
  elapsed: string | null;
  /** Fire the idempotent graceful stop-and-finalize (identical to the tray's Stop). */
  onStop: () => void;
  /** Replay the failed session's captured start params (Story 18.4 Restart). */
  onRestart: () => void;
  /** Acknowledge the failed session back to idle (Story 18.4 Dismiss). */
  onDismiss: () => void;
  /** Go on without the microphone that is silent (identical to the tray's item). */
  onQuietAlarm: () => void;
}

/**
 * The durability field as the ~1 Hz poll can actually deliver it. The Rust VM
 * makes it required, and a `RecordingStatusVm` widens to this for free — the
 * point is the `?`: a snapshot serialized before the field existed (an in-flight
 * `recording_status` across an update) is a value the compiler tracks, not an
 * unchecked cast at the one place it is read.
 */
type PolledDurability = { readonly durability?: RecordingDurabilityVm };

/** One decimal megabyte, in bytes — the meter denominator's unit (`10^6`). */
const BYTES_PER_MB = 1_000_000;

export function ActiveRecordingBanner({
  status,
  elapsed,
  onStop,
  onRestart,
  onDismiss,
  onQuietAlarm,
}: ActiveRecordingBannerProps) {
  const reducedMotion = useReducedMotion();

  // The error variant (Story 18.4) renders exactly when the Rust snapshot says
  // `failed` WITH an honest reason — a pure projection of `state` + `error`,
  // never a TS-invented fault state.
  if (status.state === "failed" && status.error !== null) {
    return (
      <div
        data-slot="active-recording-banner"
        data-variant="error"
        className="shrink-0 border-l-[3px] border-recording-red bg-recording-red/15 px-6 py-3"
      >
        <div className="flex items-center justify-between gap-4">
          <div className="flex min-w-0 items-center gap-3">
            {/* The error lamp: the bitten disc, in recording-red (reserved for
                dot/edge/fill) and ALWAYS steady — a failed session never
                pulses, reduced motion or not. Silent to a screen reader
                because "Recording failed" is spelled out beside it. */}
            <Lamp
              state="fault"
              label={null}
              data-testid="recording-error-dot"
              className="text-recording-red"
            />
            {/* The honest reason, announced assertively as a loss-risk event
                (role="alert") — the single failed-note surface (the pane
                header note moved here, mirroring 18.3's consolidation). */}
            <p role="alert" data-testid="recording-error" className="min-w-0 truncate text-sm">
              <span className="font-medium">Recording failed</span>
              <span className="text-muted-foreground"> — {status.error}</span>
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            {/* Destructive-outline Restart + neutral Dismiss: recording-red is
                NEVER on buttons, and the destructive red stays the distinct
                app-wide destructive token. Explicit focusable controls — Esc
                never restarts or dismisses. */}
            <Button type="button" variant="destructive" onClick={onRestart}>
              {BANNER_RESTART_LABEL}
            </Button>
            <Button type="button" variant="outline" onClick={onDismiss}>
              {BANNER_DISMISS_LABEL}
            </Button>
          </div>
        </div>
      </div>
    );
  }

  // Render nothing on any other terminal/idle state — the banner is otherwise
  // a live-only surface (the mic-loss warning, Story 19.4, is a live-session
  // state too).
  if (!isLiveRecording(status)) {
    return null;
  }

  // The segment currently being written is one past the closed count.
  const segment = status.segmentsClosed + 1;
  const stopping = status.state === "stopping";

  // The meter is hidden when the session-captured cap is 0 (defensive — never a
  // NaN/∞ fraction). The denominator is the VM's cap, never the settings store.
  const showMeter = status.segmentCapMb > 0;
  const capBytes = status.segmentCapMb * BYTES_PER_MB;
  const fraction = showMeter ? Math.min(1, Math.max(0, status.currentSegmentBytes / capBytes)) : 0;
  const usedMb = bytesToWholeMb(status.currentSegmentBytes);

  // The sticky, non-dismissible session warning (Story 19.4): amber left
  // edge + a persistent warning line. `held` is the app's amber token (the
  // same one the denied-permission captions use).
  // What is being lost right now is red, until the person says that they know, and has a
  // sentence of its own: another warning stands under it.
  const alarm = status.alarm !== undefined && !status.alarm.quiet ? status.alarm : null;
  const warnings = [
    ...(status.alarm?.quiet === true ? [`${BANNER_QUIETED} ${status.alarm.message}`] : []),
    ...(status.warning === null ? [] : [status.warning]),
  ];

  // Story 41.6: the durability line. `status.durability` is the session's
  // never-regressing floor, computed in Rust from the ledger and the engine —
  // rendered exactly as given, with no high-water mark kept here (a second floor
  // in the UI would be a second source of truth about a promise only the engine
  // can keep, and would outlive the truth the moment Rust degraded).
  //
  // Read through {@link PolledDurability} so the absent case is a value the
  // compiler tracks: `recording_status` is polled at ~1 Hz, so a snapshot
  // serialized before this field existed can still be in flight across an
  // update. No field, no line — never a guessed "on this device".
  const { durability }: PolledDurability = status;
  const durabilityWord = durability === undefined ? null : durabilityLabel(durability);
  // The Rust-authored reason a push was refused, printed verbatim (the UI has no
  // business paraphrasing a remote's refusal).
  const durabilityReason = durability?.detail ?? null;

  return (
    <div
      data-slot="active-recording-banner"
      className={cn(
        "shrink-0 border-l-[3px] bg-card px-6 py-3",
        warnings.length === 0 || alarm !== null ? "border-recording-red" : "border-held",
      )}
    >
      {/* Assertive announcement of state + segment only (never the per-second
          elapsed): keyed content changes on start/stop/rotation. */}
      <span aria-live="assertive" className="sr-only">
        {`Recording, segment ${segment}`}
      </span>

      <div className="flex items-center justify-between gap-4">
        <div className="flex min-w-0 items-center gap-3">
          {/* The live record lamp: a filled disc, steady (never pulsing) under
              reduced motion. The word "Recording" sits beside it, so the lamp
              itself stays silent rather than announcing the state twice. */}
          <Lamp
            state="live"
            label={null}
            data-testid="recording-dot"
            className={cn("text-recording-red", !reducedMotion && "animate-pulse")}
          />
          <span className="font-medium text-sm">Recording</span>
          <span className="truncate font-mono text-muted-foreground text-sm">
            {`${elapsed ?? "0:00"} · segment ${segment} · ${formatSize(status.onDiskBytes)}`}
          </span>
        </div>

        <Button type="button" variant="destructive" disabled={stopping} onClick={onStop}>
          {stopping ? BANNER_STOPPING_LABEL : BANNER_STOP_LABEL}
        </Button>
      </div>

      {/* The persistent warning line (Story 19.4): non-dismissible (no close
          affordance), announced as an alert once when it appears, and rendered
          for as long as the snapshot carries it (i.e. the rest of the session). */}
      {alarm !== null && (
        <div
          data-testid="recording-alarm"
          className="mt-2 flex flex-wrap items-center justify-between gap-3 rounded-md border border-recording-red bg-recording-red/25 px-3 py-2"
        >
          <div className="flex min-w-0 flex-1 basis-64 items-start gap-3">
            <MicOff aria-hidden="true" className="mt-0.5 size-5 shrink-0 text-recording-red" />
            {/* Announced once: the sentence is the recorder's and stands while it repeats. */}
            <p role="alert" className="min-w-0 text-sm">
              <span className="block font-semibold">{BANNER_ALARM_TITLES[alarm.kind]}</span>
              <span className="text-muted-foreground">{alarm.message}</span>
            </p>
          </div>
          <Button type="button" variant="outline" onClick={onQuietAlarm}>
            {BANNER_QUIET_LABEL}
          </Button>
        </div>
      )}
      {warnings.map((warning) => (
        <p
          key={warning}
          role="alert"
          data-testid="recording-warning"
          className="mt-1.5 flex items-center gap-1.5 text-held text-xs"
        >
          {/* This was a bare ⚠ — an emoji, hidden from assistive tech, which
              left amber as the only thing separating a warning from a plain
              note. The icon is the shape; the `sr-only` word is the state. */}
          <TriangleAlert aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="sr-only">Warning</span>
          {warning}
        </p>
      ))}

      {/* The durability line: quiet by design — muted, small, and outside every
          live region. It changes as segments commit and push, and announcing
          each transition would be the recorder shouting about its own
          bookkeeping while the user is mid-meeting. Amber and destructive are
          both spoken for here (the warning line, the failure variant), and a
          refused push is neither — the words carry the news. */}
      {durabilityWord !== null && (
        <p
          data-testid={BANNER_DURABILITY_TESTID}
          className="mt-1.5 truncate text-muted-foreground text-xs"
          // The reason where the repo already puts a full string it does not
          // want to shout: on the line it explains (the Destination card's path
          // and preview, the sync card's file rows). No modal, no toast, no
          // second alert line, and nothing to dismiss.
          title={durabilityReason ?? undefined}
        >
          <span>{durabilityWord}</span>
          {/* A `title` is hover-only truth; assistive tech gets the same
              sentence read out beside the word, the way the sync card's
              `sr-only` clarifier keeps a title-carried path from being a path
              from nowhere. */}
          {durabilityReason !== null && <span className="sr-only">{` — ${durabilityReason}`}</span>}
        </p>
      )}

      {showMeter && (
        <div className="mt-2 flex flex-col gap-1">
          <div
            role="progressbar"
            aria-label="Segment size"
            aria-valuemin={0}
            aria-valuemax={status.segmentCapMb}
            // Clamp to the cap so assistive tech never announces ">100%" when the
            // open segment momentarily overshoots the cap before rotation; the
            // honest over-cap figure still shows in the visible caption below.
            aria-valuenow={Math.min(usedMb, status.segmentCapMb)}
            aria-valuetext={`${usedMb} / ${status.segmentCapMb} MB`}
            className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
          >
            <div
              className="h-full rounded-full bg-recording-red transition-all"
              style={{ width: `${fraction * 100}%` }}
            />
          </div>
          <span className="font-mono text-muted-foreground text-xs">
            {`segment ${segment} · ${usedMb} / ${status.segmentCapMb} MB`}
          </span>
        </div>
      )}
    </div>
  );
}
