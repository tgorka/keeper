/**
 * The Recording primary view shell (Story 16.3, ⌘5; permission pre-flight Story
 * 16.5).
 *
 * A single non-chat utility surface living beside Bridges and Settings — no chat
 * list, no timeline, no composer, no live capture state (deferred to 16.6).
 * Story 16.5 adds the honest Screen Recording permission pre-flight above the
 * setup cards: a Permissions card hosting the live-detected tri-state rows
 * (re-detected on focus/return via {@link useRecordingPermission}; Story 20.2
 * adds the Microphone/Camera rows, present only while that source is enabled)
 * and a Start button gated on the grants — disabled with the highest-priority
 * blocking permission named until every required grant is green.
 * The whole surface is capability-gated at the app-shell / sidebar level so it
 * renders only when `recording` is on (desktop macOS ≥ 13.0), never a dead
 * affordance.
 *
 * It reuses the {@link BridgesPane} outer chrome (`<section>`/`<header>`/
 * `<ScrollArea>`) for visual consistency with the other primary views, but — per
 * UX-DR29 — centers its content at content-max-width (`mx-auto w-full
 * max-w-[720px]`, the conversation-pane realization) rather than going full-bleed.
 */
import { AudioLines, NotebookText } from "lucide-react";
import { useEffect, useState } from "react";
import { RecordingSummaryCard } from "@/components/layout/recording-summary-card";
import { ActiveRecordingBanner } from "@/components/recording/active-recording-banner";
import { LidQuestion } from "@/components/recording/lid-question";
import { RecordingAdvancedControls } from "@/components/recording/recording-advanced-controls";
import { RecordingAudioControls } from "@/components/recording/recording-audio-controls";
import { RecordingDestinationControls } from "@/components/recording/recording-destination-controls";
import { RecordingMetaCard } from "@/components/recording/recording-meta-card";
import {
  CAMERA_PERMISSION_NAME,
  CAMERA_ROW_NOTE,
  MICROPHONE_PERMISSION_NAME,
  MICROPHONE_ROW_NOTE,
  RecordingPermissionRow,
  SCREEN_RECORDING_NOTES,
  SCREEN_RECORDING_PERMISSION_NAME,
} from "@/components/recording/recording-permission-row";
import { RecordingSourcePicker } from "@/components/recording/recording-source-picker";
import { RecordingWebcamControls } from "@/components/recording/recording-webcam-controls";
import { RecordingSettingsControls } from "@/components/settings/recording-settings-controls";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { ScrollArea } from "@/components/ui/scroll-area";
import { useRecordedSessionSummary } from "@/hooks/use-recorded-session-summary";
import { useRecordingPermission } from "@/hooks/use-recording-permission";
import { isLiveRecording, useRecordingSession } from "@/hooks/use-recording-session";
import { useRecoveredSessions } from "@/hooks/use-recovered-sessions";
import type { RecordingPermissionVm } from "@/lib/ipc/client";
import { openRecordingsSpace, useRecordingsSpace } from "@/lib/recordings-space";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { systemAudioEnabled, useSystemAudioEnabled } from "@/lib/stores/recording-audio";
import { consumeRecordingMeta } from "@/lib/stores/recording-meta";
import {
  micDeviceId,
  micEnabled,
  microphoneThatIsOff,
  useMicEnabled,
} from "@/lib/stores/recording-mic";
import {
  recordingSources,
  selectedRecordingTarget,
  useSelectedRecordingTarget,
} from "@/lib/stores/recording-source";
import { cameraDeviceId, webcamEnabled } from "@/lib/stores/recording-webcam";
import { openTranscribeAFile, TRANSCRIBE_A_FILE_LABEL } from "@/lib/stores/transcription";

/** Honest local-only subtitle (recording voice: sentence case, no exclamation
 * marks). Recording adds zero network destinations. */
const RECORDING_SUBTITLE = "Recorded locally. Nothing uploads.";

/** The gated Start affordance's label (recording voice). */
export const START_RECORDING_LABEL = "Start recording";

/** The live-session stop affordance's label (recording voice). */
export const STOP_RECORDING_LABEL = "Stop";

/** Test id for the way across to the Recordings space in Notes. */
export const RECORDINGS_SPACE_TESTID = "recording-open-recordings-space";

/**
 * The label on that button (Story 45.19).
 *
 * It carries the space's OWN name rather than the word "Recordings", because a
 * default space is renameable (AD-79) and a button naming a space the sidebar
 * calls something else is a button about a different place. The verb is "Open"
 * rather than "Notes", because the destination is one space and not the whole
 * notes surface.
 */
export function recordingsSpaceLabel(spaceName: string): string {
  return `Open ${spaceName} in Notes`;
}

/**
 * The highest-priority blocking permission's name (Story 20.2, FR-67): Screen
 * Recording → Microphone → Camera. A source leg blocks only while enabled
 * (`Some`/non-null) and not granted; `null` when nothing blocks.
 */
export function blockingPermissionName(permission: RecordingPermissionVm): string | null {
  if (permission.screenRecording !== "granted") {
    return SCREEN_RECORDING_PERMISSION_NAME;
  }
  if (permission.microphone != null && permission.microphone !== "granted") {
    return MICROPHONE_PERMISSION_NAME;
  }
  if (permission.camera != null && permission.camera !== "granted") {
    return CAMERA_PERMISSION_NAME;
  }
  return null;
}

/** Names the blocking permission while Start is disabled (FR-67). */
export function startBlockedNote(permissionName: string): string {
  return `Start needs the ${permissionName} permission.`;
}

/**
 * Whether Start may be pressed, and which permission it waits for when not
 * (Story 20.2, 21.3). Shared by this pane and a note's record block, so the
 * two cannot disagree about what a start needs.
 *
 * Video sessions take the Rust-aggregated `canStart`. An audio-only session
 * re-derives the gate from the legs the MODE actually needs — Screen
 * Recording only while system audio is on, the mic leg only while the mic is
 * on; a mic-only session never demands the screen grant at all.
 */
export function startGate(
  permission: RecordingPermissionVm,
  audioOnly: boolean,
  systemAudio: boolean,
  mic: boolean,
): { canStart: boolean; blockedBy: string | null } {
  if (!audioOnly) {
    return {
      canStart: permission.canStart,
      // `?? SCREEN_RECORDING_PERMISSION_NAME`: a disabled Start must always
      // tell the user what to fix, should the name and `canStart` ever drift.
      blockedBy: permission.canStart
        ? null
        : (blockingPermissionName(permission) ?? SCREEN_RECORDING_PERMISSION_NAME),
    };
  }
  const screenOk = !systemAudio || permission.screenRecording === "granted";
  const micOk = !mic || permission.microphone == null || permission.microphone === "granted";
  const anySource = systemAudio || mic;
  const canStart = screenOk && micOk && anySource;
  return {
    canStart,
    blockedBy:
      canStart || !anySource
        ? null
        : !screenOk
          ? SCREEN_RECORDING_PERMISSION_NAME
          : MICROPHONE_PERMISSION_NAME,
  };
}

/** How often a shell that hides Recording asks whether one runs after all. */
export const HIDDEN_RECORDING_POLL_MS = 5_000;

/**
 * The running recording, for a shell whose home hides the Recording view: the
 * same banner, with Stop, while the session is live and nothing after it. What
 * a session ended as is the tray's and the notification's to say (Story 18.4);
 * Restart would start a recording nobody can see.
 */
export function HiddenRecordingBanner() {
  // Asked while idle too: a start under way when the view was hidden goes live
  // later, and no one else on screen would say so.
  const { status, elapsed, stop, quietAlarm } = useRecordingSession(HIDDEN_RECORDING_POLL_MS);
  if (!isLiveRecording(status)) {
    return null;
  }
  return (
    <ActiveRecordingBanner
      status={status}
      elapsed={elapsed}
      onStop={() => void stop()}
      onRestart={() => {}}
      onDismiss={() => {}}
      onQuietAlarm={() => void quietAlarm()}
    />
  );
}

/** Placeholder copy for each not-yet-built setup card (recording voice). */
const PLACEHOLDER_COPY = "Configured in a later update.";

/** The setup cards this shell reserves. "Source" (Story 19.1 — the live
 * application/window/display picker), "Audio" (Story 19.2 — the system-audio
 * toggle), "Webcam" (Story 20.1, FR-70 — the separate-file camera switch +
 * picker), "Segmenting" (Story 17.5, FR-72 — the shared segment-size +
 * duration-cap control), "Destination" and "Advanced" (Story 19.5 — the folder
 * chooser and the collapsed fps group) are all live. */
const SETUP_CARDS: readonly string[] = [
  "Source",
  "Audio",
  "Webcam",
  "Destination",
  "Segmenting",
  "Advanced",
];

export function RecordingPane() {
  const {
    permission,
    failure: permissionFailure,
    request,
    openSettings,
    requestMicrophone,
    openMicrophoneSettings,
    requestCamera,
    openCameraSettings,
    refresh,
  } = useRecordingPermission();
  const { status, sessionFolders, elapsed, start, stop, acknowledge, quietAlarm, adoptRetitled } =
    useRecordingSession();
  const live = isLiveRecording(status);
  // The microphone a closed lid has switched off, while the person is asked about it.
  const [microphoneOff, setMicrophoneOff] = useState<string | null>(null);
  /** Start with the selections as they stand, consuming the Next-session fields. */
  const begin = (microphone: boolean) =>
    void start(
      selectedRecordingTarget(),
      systemAudioEnabled(),
      microphone,
      microphone ? micDeviceId() : null,
      webcamEnabled(),
      cameraDeviceId(),
      // Story 21.5: consume the Next-session fields (clears the form; an untouched form
      // ships no meta at all).
      consumeRecordingMeta(),
    );
  // The Recordings space in Notes, when the vault has one (Story 45.19).
  const recordingsSpace = useRecordingsSpace();
  // A recording made elsewhere can be transcribed from here too (the menu's
  // Transcribe a File…, one step closer); only on a Mac that can transcribe.
  const canTranscribe = useCapabilitiesStore((s) => s.capabilities.transcription);
  // The completion (finalized) and in-app recovery (recovered) terminals both
  // render the summary card from the on-disk manifest for the session folder
  // (Story 20.3): fetch it once the terminal settles with a folder.
  const isCompletionTerminal = status.state === "finalized" || status.state === "recovered";
  const terminalSummary = useRecordedSessionSummary(
    status.outputPath,
    isCompletionTerminal && status.outputPath !== null,
  );
  // Cross-restart / prior-run orphan notices (Story 20.3): scan disk for
  // unacknowledged `recovered` sessions on the idle/pre-record surface. Re-scan
  // after a session finalizes so a fresh salvage surfaces without a remount.
  const {
    sessions: recoveredSessions,
    refresh: refreshRecovered,
    acknowledge: acknowledgeRecovered,
    retitled: retitledRecovered,
  } = useRecoveredSessions();
  useEffect(() => {
    if (status.state === "finalized" || status.state === "recovered") {
      refreshRecovered();
    }
  }, [status.state, refreshRecovered]);
  // The disabled-Start note names the highest-priority blocker (Story 20.2):
  // Screen Recording → Microphone → Camera, or the legs an audio-only session
  // actually needs (Story 21.3) — see `startGate`.
  const { canStart: effectiveCanStart, blockedBy } = startGate(
    permission,
    useSelectedRecordingTarget().kind === "audioOnly",
    useSystemAudioEnabled(),
    useMicEnabled(),
  );

  return (
    <section
      aria-label="Recording"
      // Last child of the shell row, so the trailing edge cancels; see
      // DESIGN.md → Elevation & Depth.
      className="flex min-w-0 flex-1 flex-col border-border border-r bg-background last:border-r-0"
    >
      <header className="flex shrink-0 items-start justify-between gap-4 border-border border-b px-6 py-4">
        <div className="flex min-w-0 flex-col items-start gap-1">
          <div className="min-w-0">
            <h1 className="font-heading text-title">Recording</h1>
            <p className="text-muted-foreground text-sm">{RECORDING_SUBTITLE}</p>
          </div>
          {/* The way across to the notes side (Story 45.19, FR-197), present
              only while the two are actually linked: a vault with a Recordings
              space. A vault nobody has chosen, an unreadable space list and a
              Recordings space the user deleted (Story 45.17) all take the
              button away rather than leaving one that lands nowhere. */}
          {recordingsSpace !== null && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              className="-ml-2"
              data-testid={RECORDINGS_SPACE_TESTID}
              onClick={() => {
                openRecordingsSpace(recordingsSpace);
              }}
            >
              <NotebookText className="size-4" aria-hidden="true" />
              {recordingsSpaceLabel(recordingsSpace.name)}
            </Button>
          )}
          {canTranscribe && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              className="-ml-2"
              onClick={() => void openTranscribeAFile()}
            >
              <AudioLines className="size-4" aria-hidden="true" />
              {TRANSCRIBE_A_FILE_LABEL}
            </Button>
          )}
        </div>
        <div className="flex shrink-0 flex-col items-end gap-1">
          {/* The live record dot / ticking elapsed / Stop cluster now lives in
              the pinned banner below the header (Story 18.3) — the header keeps
              only the idle Start affordance and the terminal notes. */}
          {!live && (
            <Button
              type="button"
              disabled={!effectiveCanStart}
              onClick={() => {
                // Story 19.1: start the session for the picker's selected target
                // (a display or an application; the main display by default).
                // Story 19.2/19.3/20.1: thread the three capture switches, read
                // imperatively at click time. All three are ON by default and
                // REMEMBERED since 2026-09-13 (spec *Recording remembers which
                // sources are on*); the device ids stay per-session, `null`
                // meaning the system default. A source that is off ships no
                // fields for it at all.
                const off = micEnabled()
                  ? microphoneThatIsOff(micDeviceId(), recordingSources())
                  : null;
                if (off === null) begin(micEnabled());
                else setMicrophoneOff(off);
              }}
            >
              {START_RECORDING_LABEL}
            </Button>
          )}
          {blockedBy !== null && !live && (
            <p className="text-muted-foreground text-xs">{startBlockedNote(blockedBy)}</p>
          )}
          {/* The finalized outcome moved from a header one-liner (Story 16.6)
              into the completion Card in the scrolling body below (Story 20.3):
              segment count · size, the folder in mono, and Reveal in Finder. */}
          {/* The failed note lives in the banner's error variant now (Story
              18.4) — a single failure surface, mirroring 18.3's header→banner
              consolidation. */}
        </div>
      </header>

      <LidQuestion
        microphone={microphoneOff}
        onWithout={() => begin(false)}
        onClose={() => setMicrophoneOff(null)}
      />

      {/* The in-app active-recording banner + segment meter (Story 18.3):
          pinned between the header and the scrolling body, persistent while
          live, and a pure renderer of the enriched Rust snapshot. Story 18.4:
          on `failed` + `error` it renders the filled recording-red error
          variant with Restart (re-invokes Start with the current capture
          selections) and Dismiss (→ `recording_acknowledge`); it renders `null`
          on any other terminal/idle state. */}
      <ActiveRecordingBanner
        status={status}
        elapsed={elapsed}
        onStop={() => {
          void stop();
        }}
        onRestart={() => {
          // Story 18.4 Restart: re-invoke Start with the CURRENT capture
          // selections, read from the same module-level stores the Start button
          // uses. Reading the stores (not a per-mount hook ref) keeps Restart
          // honest across a view remount — closing/reopening the Recording view
          // resets the hook's local state but never the stores, so Restart can
          // never silently revert a chosen app/mic/webcam/display to the
          // defaults.
          begin(micEnabled());
        }}
        onDismiss={() => {
          void acknowledge();
        }}
        onQuietAlarm={() => {
          void quietAlarm();
        }}
      />

      <ScrollArea className="min-h-0 flex-1">
        {/* UX-DR93: cards fill the pane; metadata fields keep their own measure. */}
        <div className="flex w-full flex-col gap-6 p-6">
          {/* The completion / in-app-recovery card (Story 20.3, FR-71/FR-73):
              a finalized session renders the plain completion card; the in-app
              `recovered` terminal renders the same shape with a warning edge.
              N/size come from the on-disk manifest (never `segmentsClosed`);
              the card degrades to folder + Reveal when the summary is
              unavailable. */}
          {isCompletionTerminal && status.outputPath !== null && (
            <RecordingSummaryCard
              variant={status.state === "recovered" ? "recovered" : "completion"}
              sessionFolder={status.outputPath}
              title={terminalSummary?.title ?? null}
              screenSegmentCount={terminalSummary?.screenSegmentCount ?? null}
              totalBytes={terminalSummary?.totalBytes ?? null}
              microphoneSilentSeconds={terminalSummary?.microphoneSilentSeconds ?? null}
              // Story 40.4: a rename MOVES the session, and this card's folder
              // comes from the snapshot. Hand the move to the hook that owns the
              // snapshot — the card's own override dies with this pane, which is
              // unmounted on every primary-view switch, and the next mount would
              // otherwise re-adopt the folder the rename invalidated (a Reveal
              // that opens nothing and a summary fetch that always fails).
              onRetitled={(summary) => {
                adoptRetitled(summary);
                refreshRecovered();
              }}
            />
          )}
          {/* Cross-restart / prior-run orphan notices (Story 20.3, FR-73): one
              warning-edged recovery card per unacknowledged `recovered` session
              on disk, each independently dismissable (dismiss latches the
              one-time notice). Hidden entirely while a session is live, and the
              current in-app `recovered` terminal (already shown above) is
              filtered out so a just-salvaged session never double-renders — by
              EVERY folder that session is known by, because a rename moves it
              and a scan that predates the move still lists the old path. */}
          {!live &&
            recoveredSessions
              .filter((session) => !sessionFolders.includes(session.sessionFolder))
              .map((session) => (
                <RecordingSummaryCard
                  key={session.sessionFolder}
                  variant="recovered"
                  sessionFolder={session.sessionFolder}
                  title={session.title}
                  screenSegmentCount={session.screenSegmentCount}
                  totalBytes={session.totalBytes}
                  microphoneSilentSeconds={session.microphoneSilentSeconds ?? null}
                  // The card hands back the folder the session is at NOW; a
                  // latch keyed on the path a rename invalidated loads no
                  // manifest and dismisses nothing.
                  onDismiss={(folder) => {
                    acknowledgeRecovered(folder);
                  }}
                  // A rename moves the folder, and every entry in this list —
                  // its key, and the path Dismiss latches — is that folder.
                  // Adopt the move into the entry immediately (a re-scan is a
                  // round trip, and may fail), then re-list from disk.
                  onRetitled={(summary) => {
                    retitledRecovered(session.sessionFolder, summary);
                    refreshRecovered();
                  }}
                />
              ))}
          {/* The Next-session metadata card (Story 21.5): optional Title /
              Participants / Note for the NEXT session, consumed (and cleared)
              by Start into the local manifest; "Use previous" re-fills. */}
          <RecordingMetaCard />
          {/* The permission pre-flight (Story 16.5; mic/camera rows Story 20.2)
              sits above the setup cards: live-detected at render, re-detected
              on focus/return and on every enabled-source change. The Microphone
              and Camera rows render only while that source is enabled (their
              VM legs are non-null) — an absent row is a disabled source, never
              a hidden blocker. */}
          <Card size="sm">
            <CardHeader>
              <CardTitle>Permissions</CardTitle>
            </CardHeader>
            <CardContent className="flex flex-col gap-5">
              <RecordingPermissionRow
                name={SCREEN_RECORDING_PERMISSION_NAME}
                access={permission.screenRecording}
                notes={SCREEN_RECORDING_NOTES}
                onRequest={() => {
                  void request();
                }}
                onOpenSettings={openSettings}
              />
              {permission.microphone != null && (
                <RecordingPermissionRow
                  name={MICROPHONE_PERMISSION_NAME}
                  access={permission.microphone}
                  notes={[MICROPHONE_ROW_NOTE]}
                  onRequest={() => {
                    void requestMicrophone();
                  }}
                  onOpenSettings={openMicrophoneSettings}
                />
              )}
              {permission.camera != null && (
                <RecordingPermissionRow
                  name={CAMERA_PERMISSION_NAME}
                  access={permission.camera}
                  notes={[CAMERA_ROW_NOTE]}
                  onRequest={() => {
                    void requestCamera();
                  }}
                  onOpenSettings={openCameraSettings}
                />
              )}
              {permissionFailure !== null && (
                <p role="alert" className="text-destructive text-xs">
                  {permissionFailure}
                </p>
              )}
            </CardContent>
          </Card>

          {SETUP_CARDS.map((title) =>
            title === "Source" ? (
              // The live source picker (Story 19.1): displays + applications,
              // polled ~3s while idle, single-select, app-scope disclosed.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  {/* Pause the ~3s source poll while recording (Story 19.1):
                      the setup cards stay mounted during a live session, so the
                      picker must stop spawning enumeration children.

                      The Screen Recording verdict comes from THIS pane's single
                      pre-flight (the same one the Permissions row above renders).
                      The picker's enumeration prompts when the grant is missing, so
                      it must not run before then — and it must resume the instant
                      the pre-flight re-probes to "granted" on the return from
                      System Settings, which passing the live value here does. */}
                  <RecordingSourcePicker
                    active={!live}
                    screenRecording={permission.screenRecording}
                  />
                </CardContent>
              </Card>
            ) : title === "Audio" ? (
              // The live Audio card (Story 19.2): the system-audio Switch,
              // default on, with the content-audio label and disclosure.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  <RecordingAudioControls active={!live} onPermissionSettled={refresh} />
                </CardContent>
              </Card>
            ) : title === "Webcam" ? (
              // The live Webcam card (Story 20.1, FR-70): the separate-file
              // camera Switch (default on and remembered) + the flat camera
              // picker; the lazy Camera-TCC request fires only on an explicit
              // enable. `active` freezes pre-Start reconciliation while a
              // session is live.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  <RecordingWebcamControls active={!live} onPermissionSettled={refresh} />
                </CardContent>
              </Card>
            ) : title === "Segmenting" ? (
              // The live pre-record segmentation controls (Story 17.5): the
              // same shared control Settings → Recording mounts, bound to one
              // store so the two surfaces mirror each other.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  <RecordingSettingsControls />
                </CardContent>
              </Card>
            ) : title === "Destination" ? (
              // The live Destination folder chooser (Story 19.5): the same
              // shared control Settings → Recording mounts — the effective
              // folder, the native dir picker, next-session scope.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  {/* This surface collects the next-session title, so its
                      preview renders against it; Settings has no meta card and
                      previews untitled. */}
                  <RecordingDestinationControls withNextSessionTitle />
                </CardContent>
              </Card>
            ) : title === "Advanced" ? (
              // The collapsed Advanced group (Story 19.5): fps 10/15/30/60 behind a
              // hand-rolled disclosure, shared with Settings → Recording.
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                </CardHeader>
                <CardContent>
                  <RecordingAdvancedControls />
                </CardContent>
              </Card>
            ) : (
              <Card key={title} size="sm">
                <CardHeader>
                  <CardTitle>{title}</CardTitle>
                  <p className="text-muted-foreground text-sm">{PLACEHOLDER_COPY}</p>
                </CardHeader>
              </Card>
            ),
          )}
        </div>
      </ScrollArea>
    </section>
  );
}
