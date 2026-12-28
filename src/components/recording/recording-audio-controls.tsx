/**
 * The live Audio card — the System-audio toggle (Story 19.2, FR-69) and the
 * microphone picker (Story 19.3, FR-69, AD-36).
 *
 * The system-audio row is a single default-on `Switch` labelled as
 * content-audio ("the audio the recorded content plays"), not a device pick —
 * there is no output-device chooser here. Inline disclosure states plainly
 * that system audio and microphone are separate tracks (never a mix) and that
 * keeper's own notification sounds are excluded from the file. When the toggle
 * is off, an honest line replaces the "separate track" note: the recording
 * will have no content audio.
 *
 * The mic row (Story 19.3) is a `Switch` (default **on** since 2026-09-13) plus
 * a device `Select` with "System default input" always the first/default option
 * and each enumerated input device below it; the picker is disabled/greyed with
 * a helper caption while the mic is off. Enabling the Switch by hand is the one
 * trigger for the lazy microphone permission request
 * (`request_microphone_permission` — never requested preemptively, never on
 * render, and never by the switch merely STARTING on), and the outcome surfaces
 * as an honest inline caption: granted → the voice records as its own track;
 * denied → Start is blocked while the mic stays enabled (Story 20.2 — the
 * pre-flight row names it), with the System Settings fix path.
 *
 * Whether those two rows are on is REMEMBERED (spec *Recording remembers which
 * sources are on*): the session stores they bind to
 * ({@link recording-audio.ts}, {@link recording-mic.ts}) are seeded once per
 * launch from `recording_capture_sources_get` and written back on every toggle
 * through {@link recording-capture-sources.ts}. The mic DEVICE stays
 * per-session. Destination/fps (19.5) stay out of scope.
 *
 * The Echo cancellation row (Story 22.7) is the one row on the shared
 * `recording-settings` mirror, default **off**, sitting under the device picker
 * because it is a property of the mic feed. It states both costs plainly (a mono
 * mic track, non-defeatable voice-band noise suppression) and that it applies to
 * the next Recording Session — the sidecar binds the voice-processing unit once,
 * at Start. It greys out until hydration lands, while the mic is off, and while
 * the card is not `active` (a live session already bound its processor, and the
 * setter rejects a change).
 */
import { TriangleAlert } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { logFailure } from "@/lib/failure";
import { requestMicrophonePermission, type TccPermission } from "@/lib/ipc/client";
import { LID_TITLE, lidSentence } from "@/lib/recording-lid";
import { setSystemAudioEnabled, useSystemAudioEnabled } from "@/lib/stores/recording-audio";
import {
  ensureCaptureSourcesHydrated,
  persistCaptureSources,
} from "@/lib/stores/recording-capture-sources";
import {
  isMicSelectionAvailable,
  microphoneThatIsOff,
  setMicDeviceId,
  setMicEnabled,
  useMicDeviceId,
  useMicEnabled,
} from "@/lib/stores/recording-mic";
import {
  ensureRecordingSettingsHydrated,
  recordingSettingsStore,
  useRecordingSettings,
  useRecordingSettingsWriter,
} from "@/lib/stores/recording-settings";
import { useRecordingSources } from "@/lib/stores/recording-source";

/** The Switch's label (recording voice: content-audio, not a device). */
export const SYSTEM_AUDIO_LABEL = "System audio";

/** The content-audio caption under the label. */
export const SYSTEM_AUDIO_CAPTION = "The audio the recorded content plays.";

/** The separate-tracks / keeper-excluded disclosure, shown while on. */
export const SYSTEM_AUDIO_DISCLOSURE =
  "System audio and microphone are recorded as separate tracks, never mixed. " +
  "keeper's own notification sounds are excluded.";

/** The honest off-state line — no content audio will be recorded. */
export const SYSTEM_AUDIO_OFF_NOTE =
  "System audio is off. The recording will have no content audio.";

/** Test id for the switch control. */
export const SYSTEM_AUDIO_SWITCH_TESTID = "system-audio-switch";

/** The mic Switch's label (Story 19.3). */
export const MIC_LABEL = "Microphone";

/** The separate-track caption under the mic label. */
export const MIC_CAPTION = "Your voice, recorded as its own separate track.";

/** The honest off-state helper (greys the picker) — no voice will be recorded. */
export const MIC_OFF_NOTE = "The microphone is off. The recording will have no voice track.";

/** The device picker's always-first default option. */
export const MIC_DEFAULT_DEVICE_LABEL = "System default input";

/** The line that says that the chosen microphone hears nothing now. */
export const MIC_OFF_TESTID = "recording-mic-off";

/** The honest granted caption after the lazy permission request. */
export const MIC_PERMISSION_GRANTED_NOTE =
  "Microphone access is granted. Your voice records as its own track.";

/** The honest denied caption — an enabled mic that is not granted blocks
 * Start (Story 20.2; the pre-flight row names it), and the fix path is System
 * Settings (re-prompting is impossible once denied). */
export const MIC_PERMISSION_DENIED_NOTE =
  "Microphone access is denied. Recording can't start while the microphone is on — allow " +
  "keeper under System Settings → Privacy & Security → Microphone, or turn the microphone off.";

/** Test id for the mic switch control. */
export const MIC_SWITCH_TESTID = "mic-switch";

/** Test id for the mic device Select trigger. */
export const MIC_DEVICE_SELECT_TESTID = "mic-device-select";

/** The echo-cancellation Switch's label (Story 22.7). */
export const ECHO_CANCELLATION_LABEL = "Echo cancellation";

/** The honest caption: what it buys, and what it costs. */
export const ECHO_CANCELLATION_CAPTION =
  "Stops the microphone from re-recording what your speakers are playing.";

/** The costs, stated plainly — this is not a free switch. */
export const ECHO_CANCELLATION_COST_NOTE =
  "The microphone track becomes mono and gets voice-band noise suppression that can't be " +
  "turned off separately.";

/** Honest scope note: the sidecar binds the processor once, at Start. */
export const ECHO_CANCELLATION_NEXT_SESSION_NOTE = "Applies to the next Recording Session.";

/** Test id for the echo-cancellation switch control. */
export const ECHO_CANCELLATION_SWITCH_TESTID = "echo-cancellation-switch";

/** Sentinel `Select` value for the system default input (`micDeviceId: null`)
 * — Radix Select item values must be non-empty strings, and no real device id
 * collides with this reserved token. */
const MIC_DEFAULT_DEVICE_VALUE = "__default__";

export interface RecordingAudioControlsProps {
  /** Whether the setup surface is interactive (mirrors the source picker):
   * `false` while a session is live, freezing pre-Start reconciliation so a
   * mounted-but-inactive card never rewrites the user's mic selection. */
  active?: boolean;
  /** Fired once the enable-triggered microphone permission request has settled
   * (Story 20.2). The pre-flight surface passes its `refresh` here so the
   * Microphone pre-flight row and the Start gate re-probe the live grant the
   * moment the OS prompt is answered — rather than waiting on an incidental
   * window focus/return event. A no-op when omitted. */
  onPermissionSettled?: () => void;
}

export function RecordingAudioControls({
  active = true,
  onPermissionSettled,
}: RecordingAudioControlsProps = {}) {
  const enabled = useSystemAudioEnabled();
  const micOn = useMicEnabled();
  const deviceId = useMicDeviceId();
  const sources = useRecordingSources();
  const microphones = sources?.microphones ?? [];
  const off = micOn ? microphoneThatIsOff(deviceId, sources) : null;
  // Story 22.7: echo cancellation is a PERSISTED pre-recording setting (unlike
  // the ephemeral mic toggle beside it), so it binds to the same shared
  // `recording-settings` mirror Settings → Recording and the Advanced group
  // use — editing it here and there stays in lockstep.
  const settings = useRecordingSettings();
  // A refused write reverts the switch; this is the sentence that says why.
  const { refusal: echoRefusal, write } = useRecordingSettingsWriter();
  useEffect(() => {
    void ensureRecordingSettingsHydrated();
    // Which sources are on is a persisted answer too, read once per launch and
    // seeded into the three session stores (spec *Recording remembers which
    // sources are on*).
    void ensureCaptureSourcesHydrated();
  }, []);

  // Pre-Start reconciliation (Story 19.4): a specifically-selected mic that
  // vanished from the live enumeration falls back to "System default input"
  // (`null`), so Start never ships a dead device id. The default/`null`
  // selection is never touched (always available), a never-polled `null`
  // sources list reconciles nothing, and the reset is a store write only —
  // no permission re-request, no Start gating. Gated on `active` for parity
  // with the source picker's pause-while-live contract: the card stays mounted
  // during a live session, and a live-session poll must never silently reset
  // the selection mid-recording (the running sidecar owns the mic by then).
  useEffect(() => {
    if (active && !isMicSelectionAvailable(deviceId, sources)) {
      setMicDeviceId(null);
    }
  }, [active, deviceId, sources]);
  // The lazy permission outcome (Story 19.3): `null` until the user enables
  // the mic (nothing is probed on render), then the honest tri-state from the
  // one request the enable triggered. Component-local — like the toggle it
  // mirrors, it is ephemeral setup-surface state.
  const [micPermission, setMicPermission] = useState<TccPermission | null>(null);
  // Every toggle bumps this generation counter so a late or out-of-order
  // permission resolution from a superseded enable can never overwrite the
  // caption for the current state (rapid on→off→on fires overlapping requests).
  const micRequestSeq = useRef(0);

  /**
   * The system-audio switch: move the session store, then remember it (spec
   * *Recording remembers which sources are on*). The store moves first so the
   * switch never waits on IPC; the write is best-effort and takes Rust's
   * effective answer back, so a key a config file pins visibly refuses to move.
   */
  const onSystemAudioToggle = (checked: boolean) => {
    setSystemAudioEnabled(checked);
    void persistCaptureSources({ systemAudio: checked });
  };

  const onMicToggle = (checked: boolean) => {
    setMicEnabled(checked);
    void persistCaptureSources({ microphone: checked });
    const requestId = micRequestSeq.current + 1;
    micRequestSeq.current = requestId;
    if (checked) {
      // The lazy-permission hinge (FR-69, AD-36): enabling the source is the
      // ONE trigger for the microphone permission request — exactly once per
      // enable, never preemptively, never at Start. A sidecar failure makes
      // no claim either way (no caption) rather than crashing. The generation
      // guard drops any resolution that a newer toggle has already superseded.
      void requestMicrophonePermission()
        .then((status) => {
          if (requestId === micRequestSeq.current) setMicPermission(status);
        })
        .catch((raw: unknown) => {
          logFailure("recording.micPermission")(raw);
          if (requestId === micRequestSeq.current) setMicPermission(null);
        })
        .finally(() => {
          // Re-probe the pre-flight now the OS prompt has resolved (Story 20.2):
          // the enable-time probe read `NotDetermined` while the prompt was on
          // screen, so the Microphone row + Start would otherwise stay stale
          // until an unrelated focus event. Fired regardless of the generation
          // guard — a live re-probe is idempotent and always reflects the truth.
          onPermissionSettled?.();
        });
    } else {
      // Disabling drops any prior outcome; the next enable re-requests fresh.
      setMicPermission(null);
    }
  };

  // The switch is inert unless it can honestly do something: not before the
  // first hydration lands (no fake value is ever displayed), not while the mic
  // is off (there is no mic feed to process), and not while the card is
  // inactive — the live session already bound its processor at Start, and the
  // setter rejects a changed value outright.
  const echoDisabled = settings === null || !micOn || !active;

  /** Persist the echo-cancellation switch via the shared optimistic-mirror
   * store. Reads the LIVE store value (not the render snapshot) so this commit
   * never clobbers a co-setting edited concurrently on a sibling surface. */
  const onEchoToggle = (checked: boolean) => {
    const live = recordingSettingsStore.getState().settings;
    if (live === null || checked === live.echoCancellation) {
      return;
    }
    write({ ...live, echoCancellation: checked });
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-4">
        <div className="flex flex-col gap-0.5">
          <Label htmlFor="system-audio-toggle">{SYSTEM_AUDIO_LABEL}</Label>
          <p className="text-muted-foreground text-xs">{SYSTEM_AUDIO_CAPTION}</p>
        </div>
        <Switch
          id="system-audio-toggle"
          data-testid={SYSTEM_AUDIO_SWITCH_TESTID}
          checked={enabled}
          onCheckedChange={onSystemAudioToggle}
        />
      </div>
      {enabled ? (
        <p className="text-muted-foreground text-xs">{SYSTEM_AUDIO_DISCLOSURE}</p>
      ) : (
        <p className="text-muted-foreground text-xs">{SYSTEM_AUDIO_OFF_NOTE}</p>
      )}

      {/* The microphone row (Story 19.3): Switch (default on since 2026-09-13,
          and remembered) + device picker ("System default input" first).
          Enabling by hand is still the one trigger for the permission request;
          nothing is requested from render. */}
      <div className="flex items-center justify-between gap-4 border-border border-t pt-4">
        <div className="flex flex-col gap-0.5">
          <Label htmlFor="mic-toggle">{MIC_LABEL}</Label>
          <p className="text-muted-foreground text-xs">{MIC_CAPTION}</p>
        </div>
        <Switch
          id="mic-toggle"
          data-testid={MIC_SWITCH_TESTID}
          checked={micOn}
          onCheckedChange={onMicToggle}
        />
      </div>
      <Select
        value={deviceId ?? MIC_DEFAULT_DEVICE_VALUE}
        onValueChange={(value) => {
          setMicDeviceId(value === MIC_DEFAULT_DEVICE_VALUE ? null : value);
        }}
        disabled={!micOn}
      >
        <SelectTrigger
          className="w-full"
          data-testid={MIC_DEVICE_SELECT_TESTID}
          aria-label="Microphone device"
        >
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {/* "System default input" is ALWAYS the first (and default) option;
              the enumerated devices follow. An empty enumeration leaves only
              the default — honest, never an error. */}
          <SelectItem value={MIC_DEFAULT_DEVICE_VALUE}>{MIC_DEFAULT_DEVICE_LABEL}</SelectItem>
          {microphones.map((mic) => (
            <SelectItem key={mic.id} value={mic.id}>
              {mic.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {off !== null && (
        <p data-testid={MIC_OFF_TESTID} className="flex items-start gap-1.5 text-held text-xs">
          <TriangleAlert aria-hidden="true" className="mt-px size-3.5 shrink-0" />
          <span>
            {LID_TITLE}. {lidSentence(off)}
          </span>
        </p>
      )}
      {/* Echo cancellation (Story 22.7): the one persisted setting on this
          card. Sits under the device picker because it is a property of the
          mic feed, and greys out for the same reasons the picker does. */}
      <div className="flex items-center justify-between gap-4">
        <div className="flex flex-col gap-0.5">
          <Label htmlFor="echo-cancellation-toggle">{ECHO_CANCELLATION_LABEL}</Label>
          <p className="text-muted-foreground text-xs">{ECHO_CANCELLATION_CAPTION}</p>
        </div>
        <Switch
          id="echo-cancellation-toggle"
          data-testid={ECHO_CANCELLATION_SWITCH_TESTID}
          checked={settings?.echoCancellation ?? false}
          disabled={echoDisabled}
          onCheckedChange={onEchoToggle}
        />
      </div>
      {echoRefusal !== null && (
        <p className="text-destructive text-xs" role="alert">
          {echoRefusal}
        </p>
      )}
      <p className="text-muted-foreground text-xs">
        {ECHO_CANCELLATION_COST_NOTE} {ECHO_CANCELLATION_NEXT_SESSION_NOTE}
      </p>
      {!micOn && <p className="text-muted-foreground text-xs">{MIC_OFF_NOTE}</p>}
      {micOn && micPermission === "granted" && (
        <p className="text-muted-foreground text-xs" role="status">
          {MIC_PERMISSION_GRANTED_NOTE}
        </p>
      )}
      {micOn && micPermission === "denied" && (
        <p className="text-held text-xs" role="alert">
          {MIC_PERMISSION_DENIED_NOTE}
        </p>
      )}
    </div>
  );
}
