import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  recordingPermission: vi.fn(),
  // Settings' transcription switch reads status once the capability is on.
  transcriptionStatus: vi.fn(() => new Promise(() => {})),
  requestScreenRecordingPermission: vi.fn(),
  openScreenRecordingSettings: vi.fn(),
  // The mic/camera pre-flight rows' deep links (Story 20.2).
  openMicrophoneSettings: vi.fn(() => Promise.resolve()),
  openCameraSettings: vi.fn(() => Promise.resolve()),
  recordingStart: vi.fn(),
  recordingStop: vi.fn(),
  recordingStatus: vi.fn(),
  // The banner's Dismiss acknowledges a terminal outcome (Story 18.4).
  recordingAcknowledge: vi.fn(),
  recordingQuietAlarm: vi.fn(),
  // The Audio card's mic Switch fires this lazily on enable (Story 19.3).
  requestMicrophonePermission: vi.fn(() => Promise.resolve("granted")),
  // The Webcam card's Switch fires this lazily on enable (Story 20.1).
  requestCameraPermission: vi.fn(() => Promise.resolve("granted")),
  // The "Source" card mounts the live picker (Story 19.1), which polls this.
  // A real main display keeps the default (main-display) selection available.
  listRecordingSources: vi.fn(() =>
    Promise.resolve({
      displays: [
        { id: 1, width: 3456, height: 2234, isMain: true, pixelWidth: 3456, pixelHeight: 2234 },
      ],
      applications: [],
      microphones: [],
      cameras: [],
    }),
  ),
  // A recording of sound alone asks here which microphones there are, where nothing lists them.
  recordingAudioSetup: vi.fn(() => Promise.resolve({ sources: [] })),
  // Story 42.5: the "Next session" card's Tags field completes over the one
  // tag vocabulary, so mounting the pane now reads it. An empty vocabulary is
  // this suite's world — nothing here is about completion.
  tagsVocabulary: vi.fn(() => Promise.resolve({ entries: [] })),
  // The "Segmenting" / "Destination" / "Advanced" cards mount the shared
  // settings controls (Story 17.5 + 19.5), which lazily hydrate from this read.
  recordingSettingsGet: vi.fn(() =>
    Promise.resolve({
      segmentMb: 500,
      durationCapMinutes: 30,
      destinationDir: "/Users/alice/Movies/keeper",
      fps: 30,
    }),
  ),
  // Story 41.2: the Destination card asks which synced folders are flagged on
  // mount. No flagged profile is this suite's world — today's card.
  recordingDestinationProfiles: vi.fn(() => Promise.resolve([])),
  recordingSettingsSet: vi.fn((vm: unknown) => Promise.resolve(vm)),
  // The Audio and Webcam cards read which sources are on (spec *Recording
  // remembers which sources are on*) and write a toggle back through this pair.
  recordingCaptureSourcesGet: vi.fn(() =>
    Promise.resolve({ systemAudio: true, microphone: true, camera: true }),
  ),
  recordingCaptureSourcesSet: vi.fn((sources: unknown) => Promise.resolve(sources)),
  // The completion / recovery cards (Story 20.3): the summary fetch, the
  // cross-restart recovery scan, the acknowledgement latch, and Reveal.
  recordingSessionSummary: vi.fn(() =>
    Promise.resolve({
      sessionFolder: "/Users/alice/Movies/keeper/keeper-rec test.mp4",
      screenSegmentCount: 3,
      title: null,
      totalBytes: 412_000_000,
    }),
  ),
  recoveredSessionsList: vi.fn(() => Promise.resolve([])),
  recoveredSessionAcknowledge: vi.fn(() => Promise.resolve()),
  // The summary card's inline details editor (Story 40.4 title, Story 45.19 the
  // rest) — the title MOVES the session; the other four are a manifest rewrite.
  recordingRetitle: vi.fn(),
  recordingSessionMeta: vi.fn(() =>
    Promise.resolve({ title: null, participants: "", note: "", tags: "", custom: [] }),
  ),
  recordingMetaUpdate: vi.fn(),
  // Story 45.19: the header's way across to the Recordings space in Notes. No
  // vault is this suite's world, so the button is absent — the linked case has
  // its own tests below.
  notesSpaces: vi.fn(() => Promise.resolve([])),
  notesSpaceTouch: vi.fn(),
  notesVaults: vi.fn(() => Promise.resolve([])),
  revealPath: vi.fn(() => Promise.resolve()),
  // Story 42.4: the completion card resolves its note stub on mount. No stub
  // is this suite's world — the pane's job is the summary, and it must render
  // in full without one.
  recordingNoteStub: vi.fn(() => Promise.resolve(null)),
}));

// The Destination card's folder chooser (Story 19.5) opens the OS-native
// directory picker; mock it so the pane renders without a Tauri runtime.
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => Promise.resolve(null)),
}));

import { open as openFile } from "@tauri-apps/plugin-dialog";
import {
  RECORDINGS_SPACE_TESTID,
  RecordingPane,
  recordingsSpaceLabel,
  START_RECORDING_LABEL,
  STOP_RECORDING_LABEL,
  startBlockedNote,
} from "@/components/layout/recording-pane";
import {
  RECOVERY_DISMISS_LABEL,
  REVEAL_IN_FINDER_LABEL,
  SUMMARY_FOLDER_TESTID,
  SUMMARY_RETITLE_EDIT_TESTID,
  SUMMARY_RETITLE_FIELD_TESTID,
  SUMMARY_RETITLE_SAVE_TESTID,
} from "@/components/layout/recording-summary-card";
import {
  BANNER_DISMISS_LABEL,
  BANNER_RESTART_LABEL,
} from "@/components/recording/active-recording-banner";
import { LID_WITHOUT_LABEL } from "@/components/recording/lid-question";
import {
  ADVANCED_TOGGLE_TESTID,
  FPS_SELECT_TESTID,
} from "@/components/recording/recording-advanced-controls";
import {
  MIC_OFF_TESTID,
  MIC_SWITCH_TESTID,
  SYSTEM_AUDIO_LABEL,
  SYSTEM_AUDIO_SWITCH_TESTID,
} from "@/components/recording/recording-audio-controls";
import { DESTINATION_PATH_TESTID } from "@/components/recording/recording-destination-controls";
import {
  META_CUSTOM_NAME_LABEL,
  META_NOTE_LABEL,
  META_PARTICIPANTS_LABEL,
  META_TAGS_LABEL,
  META_TITLE_LABEL,
} from "@/components/recording/recording-meta-fields";
import {
  CAMERA_PERMISSION_NAME,
  CAMERA_ROW_NOTE,
  MICROPHONE_PERMISSION_NAME,
  MICROPHONE_ROW_NOTE,
  OPEN_SETTINGS_LABEL,
  permissionRowTestId,
  REQUEST_PERMISSION_LABEL,
  SCREEN_RECORDING_PERMISSION_NAME,
} from "@/components/recording/recording-permission-row";
import { WEBCAM_SWITCH_TESTID } from "@/components/recording/recording-webcam-controls";
import {
  DURATION_CAP_LABEL,
  SEGMENT_SIZE_LABEL,
} from "@/components/settings/recording-settings-controls";
import { TRANSCRIBE_A_FILE_LABEL } from "@/components/transcription/transcribe-a-file";
import { clearRecordingSessionMove, IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import type {
  NoteSpaceVm,
  NoteVaultVm,
  RecordingPermissionVm,
  RecordingStatusVm,
  RecordingSummaryVm,
} from "@/lib/ipc/client";
import {
  listRecordingSources,
  notesSpaces,
  notesSpaceTouch,
  openCameraSettings,
  openMicrophoneSettings,
  openScreenRecordingSettings,
  recordingAcknowledge,
  recordingAudioSetup,
  recordingPermission,
  recordingRetitle,
  recordingSessionSummary,
  recordingStart,
  recordingStatus,
  recordingStop,
  recoveredSessionAcknowledge,
  recoveredSessionsList,
  requestCameraPermission,
  requestMicrophonePermission,
  requestScreenRecordingPermission,
  revealPath,
} from "@/lib/ipc/client";
import type { RecordingAudioSourceVm } from "@/lib/ipc/gen/RecordingAudioSourceVm";
import type { RecordingDeviceVm } from "@/lib/ipc/gen/RecordingDeviceVm";
import {
  LID_ANYWAY_LABEL,
  LID_READY_LABEL,
  LID_READY_TITLE,
  LID_TITLE,
  lidSentence,
} from "@/lib/recording-lid";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { notesFiltersStore, resetNotesFiltersStoreForTest } from "@/lib/stores/notes-filters";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { resetRecordingAudioForTest, setSystemAudioEnabled } from "@/lib/stores/recording-audio";
import {
  ensureCaptureSourcesHydrated,
  resetCaptureSourcesForTest,
} from "@/lib/stores/recording-capture-sources";
import { recordingMetaStore } from "@/lib/stores/recording-meta";
import {
  resetRecordingMicForTest,
  setMicDeviceId,
  setMicEnabled,
} from "@/lib/stores/recording-mic";
import {
  recordingSourceStore,
  recordingSources,
  resetRecordingSourceForTest,
  selectRecordingTarget,
} from "@/lib/stores/recording-source";
import { resetRecordingWebcamForTest, setWebcamEnabled } from "@/lib/stores/recording-webcam";

/** The empty "Next session" form, for resetting the module-level store. */
const EMPTY_META_FIELDS = {
  title: "",
  participants: "",
  note: "",
  tags: "",
  custom: [],
};

const mockFetch = vi.mocked(recordingPermission);
const mockRequest = vi.mocked(requestScreenRecordingPermission);
const mockOpenSettings = vi.mocked(openScreenRecordingSettings);
const mockOpenMicSettings = vi.mocked(openMicrophoneSettings);
const mockOpenCameraSettings = vi.mocked(openCameraSettings);
const mockRequestMic = vi.mocked(requestMicrophonePermission);
const mockRequestCamera = vi.mocked(requestCameraPermission);
const mockStart = vi.mocked(recordingStart);
const mockStop = vi.mocked(recordingStop);
const mockStatus = vi.mocked(recordingStatus);
const mockSummary = vi.mocked(recordingSessionSummary);
const mockAcknowledge = vi.mocked(recordingAcknowledge);
const mockRecoveredList = vi.mocked(recoveredSessionsList);
const mockRecoveredAck = vi.mocked(recoveredSessionAcknowledge);
const mockReveal = vi.mocked(revealPath);
const mockRetitle = vi.mocked(recordingRetitle);

/** Where a rename lands: the path template re-rendered with the new title. */
const MOVED_FOLDER = "/Users/alice/Movies/keeper/2026/2026-07-19 1423 standup";

/** The summary `recording_retitle` resolves — the session AT ITS NEW LOCATION. */
const MOVED_SUMMARY = {
  sessionFolder: MOVED_FOLDER,
  screenSegmentCount: 3,
  title: "Standup",
  totalBytes: 412_000_000,
};

const IDLE_STATUS: RecordingStatusVm = {
  state: "idle",
  segmentsClosed: 0,
  startedAtEpochMs: null,
  outputPath: null,
  error: null,
  warning: null,
  onDiskBytes: 0,
  currentSegmentBytes: 0,
  segmentCapMb: 0,
  durability: { state: "local", detail: null },
};

const RECORDING_STATUS: RecordingStatusVm = {
  state: "recording",
  segmentsClosed: 0,
  startedAtEpochMs: 1_700_000_000_000,
  outputPath: "/Users/alice/Movies/keeper/keeper-rec test.mp4",
  error: null,
  warning: null,
  onDiskBytes: 412_000_000,
  currentSegmentBytes: 100_000_000,
  segmentCapMb: 500,
  durability: { state: "local", detail: null },
};

const GRANTED: RecordingPermissionVm = {
  screenRecording: "granted",
  microphone: null,
  camera: null,
  canStart: true,
};
const NOT_YET: RecordingPermissionVm = {
  screenRecording: "notYetRequested",
  microphone: null,
  camera: null,
  canStart: false,
};
const DENIED: RecordingPermissionVm = {
  screenRecording: "denied",
  microphone: null,
  camera: null,
  canStart: false,
};

beforeEach(async () => {
  // Which sources are on is read once per launch and seeded into the three
  // stores. Resolving it here — with what a fresh install stores — leaves every
  // case below arranging those stores directly, as they always did.
  resetCaptureSourcesForTest();
  await ensureCaptureSourcesHydrated();
  mockFetch.mockReset();
  mockFetch.mockResolvedValue(NOT_YET);
  mockRequest.mockReset();
  mockRequest.mockResolvedValue(GRANTED);
  mockOpenSettings.mockReset();
  mockOpenSettings.mockResolvedValue(undefined);
  mockStart.mockReset();
  mockStart.mockResolvedValue({ ...RECORDING_STATUS, sessionId: "a-session", linked: false });
  mockStop.mockReset();
  mockStop.mockResolvedValue(undefined);
  mockStatus.mockReset();
  mockStatus.mockResolvedValue(IDLE_STATUS);
  mockAcknowledge.mockReset();
  mockAcknowledge.mockResolvedValue(IDLE_STATUS);
  mockSummary.mockReset();
  mockSummary.mockResolvedValue({
    sessionFolder: RECORDING_STATUS.outputPath ?? "",
    screenSegmentCount: 3,
    title: null,
    totalBytes: 412_000_000,
  });
  mockRecoveredList.mockReset();
  mockRecoveredList.mockResolvedValue([]);
  mockRecoveredAck.mockReset();
  mockRecoveredAck.mockResolvedValue(undefined);
  mockReveal.mockReset();
  mockReveal.mockResolvedValue(undefined);
  mockRetitle.mockReset();
  mockRetitle.mockResolvedValue(MOVED_SUMMARY);
  // The post-rename folder outlives the pane by design (Story 40.4) — it is
  // module state, so it must be cleared between cases.
  clearRecordingSessionMove();
  // Reveal is capability-gated (Story 20.3): default ON for the base cases.
  capabilitiesStore
    .getState()
    .applySnapshot({ ...DEFAULT_CAPABILITIES, recording: true, revealInFileManager: true });
});

afterEach(() => {
  // Stop the picker's poll timer + restore the default selection between tests
  // (Story 19.1) — a leaked interval would keep firing into the next test.
  resetRecordingSourceForTest();
  // Restore the default-on system-audio toggle between tests (Story 19.2).
  resetRecordingAudioForTest();
  // Restore the default-off mic selection between tests (Story 19.3).
  resetRecordingMicForTest();
  // Restore the default-off webcam selection between tests (Story 20.1).
  resetRecordingWebcamForTest();
  // Restore the safe-default capabilities between tests (Story 20.3).
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  vi.clearAllMocks();
});

describe("RecordingPane", () => {
  it("renders the shell chrome with the honest local-only subtitle", async () => {
    render(<RecordingPane />);

    expect(screen.getByRole("region", { name: "Recording" })).toBeInTheDocument();
    expect(screen.getByText("Recorded locally. Nothing uploads.")).toBeInTheDocument();
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
  });

  it("carries Transcribe a file… only where this Mac can transcribe", async () => {
    const { unmount } = render(<RecordingPane />);
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
    expect(screen.queryByRole("button", { name: TRANSCRIBE_A_FILE_LABEL })).toBeNull();
    unmount();

    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, recording: true, transcription: true });
    render(<RecordingPane />);
    fireEvent.click(screen.getByRole("button", { name: TRANSCRIBE_A_FILE_LABEL }));
    // The menu verb's own picker, so the job reports in the verb's toast.
    await waitFor(() =>
      expect(openFile).toHaveBeenCalledWith(
        expect.objectContaining({ title: "Transcribe a file" }),
      ),
    );
  });

  it("fills the pane while keeping the header and metadata field measures local (UX-DR93)", async () => {
    render(<RecordingPane />);
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());

    // A class-drift guard, not a jsdom pixel measurement. The 1500px Mac
    // screenshot owns actual geometry; these assertions stop re-centering
    // every card just to keep the text inputs readable.
    const pane = screen.getByRole("region", { name: "Recording" });
    const header = within(pane).getByRole("heading", { name: "Recording" }).closest("header");
    expect(header).toHaveClass(
      "flex shrink-0 items-start justify-between gap-4 border-border border-b px-6 py-4",
      { exact: true },
    );

    const card = within(pane).getByText("Next session").closest('[data-slot="card"]');
    const body = card?.parentElement;
    expect(body).toHaveClass("flex", "w-full", "flex-col", "gap-6", "p-6");
    expect(body?.className).not.toMatch(/(?:^|\s)(?:mx-auto|max-w-\S+)(?:\s|$)/);
    expect(card?.className).not.toMatch(/(?:^|\s)(?:mx-auto|max-w-\S+)(?:\s|$)/);

    for (const label of [
      META_TITLE_LABEL,
      META_PARTICIPANTS_LABEL,
      META_NOTE_LABEL,
      META_TAGS_LABEL,
    ]) {
      expect(within(pane).getByLabelText(label).parentElement).toHaveClass(
        "w-full",
        "max-w-[640px]",
      );
    }
    fireEvent.click(within(pane).getByRole("button", { name: "Add field" }));
    expect(
      within(pane).getByLabelText(META_CUSTOM_NAME_LABEL).parentElement?.parentElement,
    ).toHaveClass("w-full", "max-w-[640px]");
    fireEvent.click(within(pane).getByRole("button", { name: "Remove field 1" }));
  });

  it("hosts the Permissions section above the setup cards", async () => {
    render(<RecordingPane />);

    expect(screen.getByText("Permissions")).toBeInTheDocument();
    expect(screen.getByText("Screen Recording")).toBeInTheDocument();
    // The 16.3 setup placeholders are still reserved below it.
    for (const title of ["Source", "Audio", "Webcam", "Destination", "Segmenting", "Advanced"]) {
      expect(screen.getByText(title)).toBeInTheDocument();
    }
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
  });

  it("mounts the live segmentation control inside the Segmenting card (Story 17.5)", async () => {
    render(<RecordingPane />);

    // The Segmenting card is not a placeholder — it hosts the shared
    // segment-size + duration-cap control, hydrated from the store.
    expect(await screen.findByLabelText(SEGMENT_SIZE_LABEL)).toHaveValue(500);
    expect(screen.getByLabelText(DURATION_CAP_LABEL)).toHaveValue(30);
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
  });

  it("mounts the destination chooser and the collapsed Advanced group (Story 19.5)", async () => {
    render(<RecordingPane />);

    // The Destination card shows the Rust-resolved effective folder.
    expect(await screen.findByTestId(DESTINATION_PATH_TESTID)).toHaveTextContent(
      "/Users/alice/Movies/keeper",
    );
    // The Advanced card renders collapsed — fps hidden behind the disclosure.
    expect(screen.getByTestId(ADVANCED_TOGGLE_TESTID)).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId(FPS_SELECT_TESTID)).not.toBeInTheDocument();
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
  });

  it("mounts the live system-audio control inside the Audio card, checked by default (Story 19.2)", async () => {
    render(<RecordingPane />);

    // The Audio card is not a placeholder — it hosts the system-audio Switch.
    expect(await screen.findByText(SYSTEM_AUDIO_LABEL)).toBeInTheDocument();
    expect(screen.getByTestId(SYSTEM_AUDIO_SWITCH_TESTID)).toHaveAttribute("aria-checked", "true");
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
  });

  it("disables Start and names the blocking permission until the grant is green", async () => {
    render(<RecordingPane />);

    await waitFor(() =>
      expect(screen.getByRole("button", { name: REQUEST_PERMISSION_LABEL })).toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
    expect(
      screen.getByText(startBlockedNote(SCREEN_RECORDING_PERMISSION_NAME)),
    ).toBeInTheDocument();
  });

  it("enables Start (and drops the blocking note) once granted", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
    expect(
      screen.queryByText(startBlockedNote(SCREEN_RECORDING_PERMISSION_NAME)),
    ).not.toBeInTheDocument();
    // Granted needs no action affordance.
    expect(
      screen.queryByRole("button", { name: REQUEST_PERMISSION_LABEL }),
    ).not.toBeInTheDocument();
  });

  // --- The closed lid -------------------------------------------------------

  /** The view, granted, with these microphones; the answer presses Start. */
  async function withMicrophones(microphones: RecordingDeviceVm[]) {
    mockFetch.mockResolvedValue(GRANTED);
    mockStart.mockResolvedValue({ ...IDLE_RECORDING_STATUS, sessionId: "one", linked: false });
    const list = vi.mocked(listRecordingSources);
    const before = list.getMockImplementation();
    onTestFinished(() => {
      if (before !== undefined) list.mockImplementation(before);
    });
    list.mockResolvedValue({
      displays: [
        { id: 1, width: 3456, height: 2234, isMain: true, pixelWidth: 3456, pixelHeight: 2234 },
      ],
      applications: [],
      microphones,
      cameras: [],
    });
    render(<RecordingPane />);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
    await waitFor(() => expect(recordingSources()?.microphones).toEqual(microphones));
    return () => fireEvent.click(screen.getByRole("button", { name: START_RECORDING_LABEL }));
  }
  const OWN = { id: "own", name: "MacBook Air Microphone", isDefault: true, isOff: true };

  it("asks before it records with a microphone the closed lid has switched off", async () => {
    const press = await withMicrophones([OWN, { id: "usb", name: "Desk" }]);
    expect(screen.getByTestId(MIC_OFF_TESTID)).toHaveTextContent(lidSentence(OWN.name));

    press();
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(LID_TITLE);
    expect(mockStart).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Not yet" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(mockStart).not.toHaveBeenCalled();

    // It is a question and no refusal: a person may want it without their voice.
    press();
    fireEvent.click(await screen.findByRole("button", { name: LID_WITHOUT_LABEL }));
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    const [, , microphone, device] = mockStart.mock.calls[0];
    expect([microphone, device]).toEqual([false, null]);
  });

  it("offers no recording of nothing where the microphone is all there is", async () => {
    const press = await withMicrophones([OWN]);
    act(() => {
      selectRecordingTarget({ kind: "audioOnly" });
      setSystemAudioEnabled(false);
    });
    press();
    expect(await screen.findByRole("alertdialog")).toHaveTextContent("Nothing else is recorded");
    expect(screen.queryByRole("button", { name: LID_WITHOUT_LABEL })).toBeNull();
    // They may open the lid when somebody speaks.
    fireEvent.click(screen.getByRole("button", { name: LID_ANYWAY_LABEL }));
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    const [target, system, microphone] = mockStart.mock.calls[0];
    expect([target, system, microphone]).toEqual([{ kind: "audioOnly" }, false, true]);
  });

  it("sees that the lid is opened while it asks", async () => {
    const press = await withMicrophones([OWN]);
    press();
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(LID_TITLE);
    act(() => {
      const sources = recordingSources();
      if (sources === null) throw new Error("no sources");
      recordingSourceStore
        .getState()
        .setSources({ ...sources, microphones: [{ ...OWN, isOff: false }] });
    });
    expect(screen.getByRole("alertdialog")).toHaveTextContent(LID_READY_TITLE);
    expect(mockStart).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: LID_READY_LABEL, hidden: false }));
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart.mock.calls[0][2]).toBe(true);
  });

  const answer = (sources: RecordingAudioSourceVm[]) => ({
    available: true,
    sentence: null,
    systemAudio: true,
    sources,
    destinations: [],
    lastProfileId: null,
  });

  /** The view without the grant for the screen, set to record the microphone alone. */
  async function withSoundAlone() {
    mockFetch.mockResolvedValue({ ...DENIED, microphone: "granted" });
    mockStart.mockResolvedValue({ ...IDLE_RECORDING_STATUS, sessionId: "one", linked: false });
    const setup = vi.mocked(recordingAudioSetup);
    setup.mockClear();
    const view = render(<RecordingPane />);
    act(() => {
      selectRecordingTarget({ kind: "audioOnly" });
      setSystemAudioEnabled(false);
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
    expect(recordingSources()).toBeNull();
    const start = () =>
      fireEvent.click(screen.getByRole("button", { name: START_RECORDING_LABEL }));
    return { setup, start, view };
  }

  it("asks where nothing lists the microphones: a recording of sound needs no other grant", async () => {
    const { setup, start } = await withSoundAlone();
    setup.mockResolvedValueOnce(answer([OWN]));
    // Two presses are one start.
    start();
    start();
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(LID_TITLE);
    fireEvent.click(screen.getByRole("button", { name: "Not yet" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(setup).toHaveBeenCalledTimes(1);
    expect(mockStart).not.toHaveBeenCalled();
    // Nobody is held up by a list that cannot be read.
    setup.mockRejectedValueOnce(new Error("keeper's recorder does not answer"));
    start();
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
  });

  it("sees the lid open there too", async () => {
    const { setup, start } = await withSoundAlone();
    setup.mockResolvedValueOnce(answer([OWN]));
    start();
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(LID_TITLE);
    setup.mockResolvedValueOnce(answer([{ ...OWN, isOff: false }]));
    await waitFor(
      () => expect(screen.getByRole("alertdialog")).toHaveTextContent(LID_READY_TITLE),
      { timeout: 4_500 },
    );
  });

  it("goes by what is chosen when the list has come, and starts though the view is gone", async () => {
    const { setup, start, view } = await withSoundAlone();
    let say = (_: ReturnType<typeof answer>) => {};
    const wait = () =>
      setup.mockReturnValueOnce(
        new Promise((resolve) => {
          say = resolve;
        }),
      );
    wait();
    start();
    act(() => setMicEnabled(false));
    await act(async () => say(answer([OWN])));
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart.mock.calls[0][2]).toBe(false);

    act(() => setMicEnabled(true));
    wait();
    start();
    view.unmount();
    await act(async () => say(answer([OWN])));
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(2));
    expect(mockStart.mock.calls[1][2]).toBe(true);
  });

  it("asks before Restart too", async () => {
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "failed",
      error: "keeper-rec exited unexpectedly",
    });
    await withMicrophones([OWN]);
    fireEvent.click(await screen.findByRole("button", { name: BANNER_RESTART_LABEL }));
    expect(await screen.findByRole("alertdialog")).toHaveTextContent(LID_TITLE);
    expect(mockStart).not.toHaveBeenCalled();
  });

  it("asks nothing where the microphone hears, or another one is picked", async () => {
    const press = await withMicrophones([OWN, { id: "usb", name: "Desk" }]);
    act(() => setMicDeviceId("usb"));
    expect(screen.queryByTestId(MIC_OFF_TESTID)).toBeNull();
    press();
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    const [, , microphone, device] = mockStart.mock.calls[0];
    expect([microphone, device]).toEqual([true, "usb"]);
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("request → granted flips the row and unlocks Start", async () => {
    render(<RecordingPane />);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: REQUEST_PERMISSION_LABEL })).toBeInTheDocument(),
    );

    fireEvent.click(screen.getByRole("button", { name: REQUEST_PERMISSION_LABEL }));

    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
    expect(mockRequest).toHaveBeenCalledTimes(1);
  });

  it("denied offers the System Settings deep link and keeps Start gated", async () => {
    mockFetch.mockResolvedValue(DENIED);
    render(<RecordingPane />);

    await waitFor(() =>
      expect(screen.getByRole("button", { name: OPEN_SETTINGS_LABEL })).toBeInTheDocument(),
    );
    fireEvent.click(screen.getByRole("button", { name: OPEN_SETTINGS_LABEL }));
    expect(mockOpenSettings).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
  });

  it("a failed pre-flight falls back to the safe default (Start disabled, request offered)", async () => {
    mockFetch.mockRejectedValue({
      code: "internal",
      message: "keeper-rec did not answer",
      accountId: null,
      retriable: false,
    });
    render(<RecordingPane />);

    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
    expect(
      await screen.findByRole("button", { name: REQUEST_PERMISSION_LABEL }),
    ).toBeInTheDocument();
  });

  // --- Microphone / Camera pre-flight rows (Story 20.2) --------------------

  it("renders no Microphone or Camera permission row while both sources are off", async () => {
    // Both sources are ON by default since 2026-09-13, so "off" is now an
    // arrangement rather than the starting state.
    setMicEnabled(false);
    setWebcamEnabled(false);
    render(<RecordingPane />);

    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
    expect(screen.getByTestId(permissionRowTestId(SCREEN_RECORDING_PERMISSION_NAME))).toBeVisible();
    expect(
      screen.queryByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME)),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(permissionRowTestId(CAMERA_PERMISSION_NAME)),
    ).not.toBeInTheDocument();
    // Both sources off → the probe reports both legs disabled.
    expect(mockFetch).toHaveBeenLastCalledWith(false, false);
  });

  it("renders both source rows on the shipped defaults, and Start names the blocker", async () => {
    // The cost of default-on, stated: a machine that never granted Microphone
    // or Camera meets a blocked Start naming one of them, with the row's own
    // request action beside it — nothing is prompted from render, and turning
    // the source off (which now sticks) is the other way through.
    mockFetch.mockResolvedValue({
      screenRecording: "granted",
      microphone: "notYetRequested",
      camera: "notYetRequested",
      canStart: false,
    });
    render(<RecordingPane />);

    expect(
      await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME)),
    ).toBeVisible();
    expect(screen.getByTestId(permissionRowTestId(CAMERA_PERMISSION_NAME))).toBeVisible();
    expect(mockFetch).toHaveBeenLastCalledWith(true, true);
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
    expect(screen.getByText(startBlockedNote(MICROPHONE_PERMISSION_NAME))).toBeInTheDocument();
  });

  it("an enabled+denied mic renders its row, blocks Start, and names Microphone", async () => {
    setMicEnabled(true);
    setWebcamEnabled(false);
    mockFetch.mockResolvedValue({
      screenRecording: "granted",
      microphone: "denied",
      camera: null,
      canStart: false,
    });
    render(<RecordingPane />);

    const micRow = await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME));
    expect(within(micRow).getByText(MICROPHONE_ROW_NOTE)).toBeInTheDocument();
    expect(mockFetch).toHaveBeenLastCalledWith(true, false);
    // Denied → the deep link goes to the Microphone pane.
    fireEvent.click(within(micRow).getByRole("button", { name: OPEN_SETTINGS_LABEL }));
    await waitFor(() => expect(mockOpenMicSettings).toHaveBeenCalledTimes(1));
    // Start is disabled and the note names the mic (screen is green).
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
    expect(screen.getByText(startBlockedNote(MICROPHONE_PERMISSION_NAME))).toBeInTheDocument();
    // No Camera row — the webcam stayed off.
    expect(
      screen.queryByTestId(permissionRowTestId(CAMERA_PERMISSION_NAME)),
    ).not.toBeInTheDocument();
  });

  it("an enabled+denied camera deep-links to the Camera pane (Story 20.2)", async () => {
    setMicEnabled(false);
    setWebcamEnabled(true);
    mockFetch.mockResolvedValue({
      screenRecording: "granted",
      microphone: null,
      camera: "denied",
      canStart: false,
    });
    render(<RecordingPane />);

    const cameraRow = await screen.findByTestId(permissionRowTestId(CAMERA_PERMISSION_NAME));
    fireEvent.click(within(cameraRow).getByRole("button", { name: OPEN_SETTINGS_LABEL }));
    await waitFor(() => expect(mockOpenCameraSettings).toHaveBeenCalledTimes(1));
  });

  it("an enabled+not-requested camera renders its row with the request action and names Camera", async () => {
    setMicEnabled(false);
    setWebcamEnabled(true);
    mockFetch.mockResolvedValue({
      screenRecording: "granted",
      microphone: null,
      camera: "notYetRequested",
      canStart: false,
    });
    render(<RecordingPane />);

    const cameraRow = await screen.findByTestId(permissionRowTestId(CAMERA_PERMISSION_NAME));
    expect(within(cameraRow).getByText(CAMERA_ROW_NOTE)).toBeInTheDocument();
    expect(mockFetch).toHaveBeenLastCalledWith(false, true);
    // The camera is the last (and only) blocker: Start names Camera.
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeDisabled();
    expect(screen.getByText(startBlockedNote(CAMERA_PERMISSION_NAME))).toBeInTheDocument();

    // The row's explicit request action fires the existing camera request
    // command, then re-probes live (mocked granted here).
    mockFetch.mockResolvedValue({ ...GRANTED, camera: "granted" });
    fireEvent.click(within(cameraRow).getByRole("button", { name: REQUEST_PERMISSION_LABEL }));
    await waitFor(() => expect(mockRequestCamera).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
  });

  it("the Microphone row's request action fires the mic request then re-probes (Story 20.2)", async () => {
    setMicEnabled(true);
    setWebcamEnabled(false);
    mockFetch.mockResolvedValue({
      screenRecording: "granted",
      microphone: "notYetRequested",
      camera: null,
      canStart: false,
    });
    render(<RecordingPane />);

    const micRow = await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME));
    mockFetch.mockResolvedValue({ ...GRANTED, microphone: "granted" });
    fireEvent.click(within(micRow).getByRole("button", { name: REQUEST_PERMISSION_LABEL }));

    await waitFor(() => expect(mockRequestMic).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
  });

  it("Screen Recording outranks source legs in the blocked-Start note", async () => {
    // Screen denied while the enabled mic is granted: the note must name the
    // highest-priority blocker — Screen Recording, never the mic.
    setMicEnabled(true);
    setWebcamEnabled(false);
    mockFetch.mockResolvedValue({
      screenRecording: "denied",
      microphone: "granted",
      camera: null,
      canStart: false,
    });
    render(<RecordingPane />);

    await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME));
    expect(
      screen.getByText(startBlockedNote(SCREEN_RECORDING_PERMISSION_NAME)),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(startBlockedNote(MICROPHONE_PERMISSION_NAME)),
    ).not.toBeInTheDocument();
  });

  it("toggling the mic on re-probes and mounts the Microphone row live (Story 20.2)", async () => {
    setMicEnabled(false);
    setWebcamEnabled(false);
    render(<RecordingPane />);
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
    expect(
      screen.queryByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME)),
    ).not.toBeInTheDocument();

    // Enabling the mic on the Audio card fires the lazy request (mocked
    // granted) AND flips the store — the permission hook re-probes with the
    // mic flag and the row appears without any focus/return round-trip.
    mockFetch.mockResolvedValue({ ...GRANTED, microphone: "granted" });
    fireEvent.click(await screen.findByTestId(MIC_SWITCH_TESTID));

    expect(
      await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME)),
    ).toBeVisible();
    expect(mockFetch).toHaveBeenLastCalledWith(true, false);
  });

  it("re-probes after the OS prompt resolves so Start reflects the grant with no focus event (Story 20.2)", async () => {
    setMicEnabled(false);
    setWebcamEnabled(false);
    render(<RecordingPane />);
    await waitFor(() => expect(mockFetch).toHaveBeenCalled());
    // Wait for the mount probe to RESOLVE, not merely to have been called: the row
    // only renders once it has. Left in flight, it lands after the reset below,
    // eats the queued once-value, and records a mic-off call inside the post-enable
    // window the final assertion walks — a load-dependent flake, not a real defect.
    await screen.findByTestId(permissionRowTestId(SCREEN_RECORDING_PERMISSION_NAME));

    // Model the real ordering the enable triggers: the enable-time probe (fired
    // the instant the store flips) reads the mic as not-yet-requested because the
    // OS prompt is still on screen; only once the prompt resolves does the
    // post-prompt re-sync probe read the grant. No focus/visibility event fires
    // in this test — the row + Start must still end up granted, proving the
    // re-sync is wired to the prompt's resolution, not an incidental refocus.
    mockFetch.mockReset();
    mockFetch
      .mockResolvedValueOnce({
        screenRecording: "granted",
        microphone: "notYetRequested",
        camera: null,
        canStart: false,
      })
      .mockResolvedValue({ ...GRANTED, microphone: "granted" });
    mockRequestMic.mockResolvedValue("granted");

    fireEvent.click(await screen.findByTestId(MIC_SWITCH_TESTID));

    await screen.findByTestId(permissionRowTestId(MICROPHONE_PERMISSION_NAME));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeEnabled(),
    );
    // Both post-enable probes carried the mic flag on — never a stale mic-off arg
    // from a captured closure (the regression this re-sync path guards against).
    expect(mockFetch.mock.calls.length).toBeGreaterThanOrEqual(2);
    for (const call of mockFetch.mock.calls) {
      expect(call).toEqual([true, false]);
    }
  });

  // --- Live session (Story 16.6) ------------------------------------------

  it("Start mounts the pinned active-recording banner (Recording + Stop)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    const startButton = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);

    // The live dot/elapsed/Stop cluster now lives in the banner (Story 18.3),
    // not the header — the Start affordance is gone while live.
    expect(await screen.findByText("Recording")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: STOP_RECORDING_LABEL })).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Segment size" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: START_RECORDING_LABEL })).not.toBeInTheDocument();
    expect(mockStart).toHaveBeenCalledTimes(1);
  });

  it("Start threads the system-audio toggle's current value (Story 19.2)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    // The shipped defaults since 2026-09-13: all three sources on, both
    // devices the system default (`null`).
    const startButton = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart).toHaveBeenLastCalledWith(expect.anything(), true, true, null, true, null, {
      title: undefined,
      participants: undefined,
      note: undefined,
    });
  });

  it("Start carries an off system-audio toggle through to recording_start", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    const toggle = await screen.findByTestId(SYSTEM_AUDIO_SWITCH_TESTID);
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-checked", "false");

    const startButton = screen.getByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart).toHaveBeenLastCalledWith(expect.anything(), false, true, null, true, null, {
      title: undefined,
      participants: undefined,
      note: undefined,
    });
  });

  it("Start threads a mic turned off on the card through to recording_start (Story 19.3)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    // Turning the mic OFF is the interesting direction now that on is the
    // default; the device selection is untouched (system default, null).
    const micToggle = await screen.findByTestId(MIC_SWITCH_TESTID);
    fireEvent.click(micToggle);
    expect(micToggle).toHaveAttribute("aria-checked", "false");

    const startButton = screen.getByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart).toHaveBeenLastCalledWith(expect.anything(), true, false, null, true, null, {
      title: undefined,
      participants: undefined,
      note: undefined,
    });
  });

  it("Start threads a webcam turned off on the card through to recording_start (Story 20.1)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    render(<RecordingPane />);

    const webcamToggle = await screen.findByTestId(WEBCAM_SWITCH_TESTID);
    fireEvent.click(webcamToggle);
    expect(webcamToggle).toHaveAttribute("aria-checked", "false");

    const startButton = screen.getByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart).toHaveBeenLastCalledWith(expect.anything(), true, true, null, false, null, {
      title: undefined,
      participants: undefined,
      note: undefined,
    });
  });

  it("Stop requests the graceful stop", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue(RECORDING_STATUS);
    render(<RecordingPane />);

    fireEvent.click(await screen.findByRole("button", { name: STOP_RECORDING_LABEL }));
    await waitFor(() => expect(mockStop).toHaveBeenCalledTimes(1));
  });

  it("a finalized session renders the completion card with count, size, path, and Reveal", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "finalized",
    });
    render(<RecordingPane />);

    // The completion card renders the manifest-authoritative count · size.
    expect(await screen.findByText(/Saved 3 segments · 412 MB/)).toBeInTheDocument();
    expect(screen.getByText(RECORDING_STATUS.outputPath ?? "")).toBeInTheDocument();
    // Reveal in Finder opens the folder (capability on).
    fireEvent.click(screen.getByRole("button", { name: REVEAL_IN_FINDER_LABEL }));
    await waitFor(() => expect(mockReveal).toHaveBeenCalledWith(RECORDING_STATUS.outputPath));
    // Back to the Start affordance (a terminal state is not live).
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeInTheDocument();
  });

  it("degrades the completion card to folder + Reveal (no '0 segments · 0 MB') when the summary fetch fails", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "finalized",
    });
    mockSummary.mockRejectedValue(new Error("manifest load failed"));
    render(<RecordingPane />);

    // Honest degrade: the outcome headline + folder + Reveal, never a fabricated
    // "Saved 0 segments · 0 MB" for a session that really did save.
    expect(await screen.findByText("Recording saved")).toBeInTheDocument();
    expect(screen.queryByText(/0 segments/)).not.toBeInTheDocument();
    expect(screen.queryByText(/0 MB/)).not.toBeInTheDocument();
    expect(screen.getByText(RECORDING_STATUS.outputPath ?? "")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: REVEAL_IN_FINDER_LABEL })).toBeInTheDocument();
  });

  it("hides Reveal in Finder on the completion card when the capability is off", async () => {
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, recording: true, revealInFileManager: false });
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "finalized",
    });
    render(<RecordingPane />);

    expect(await screen.findByText(/Saved 3 segments · 412 MB/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: REVEAL_IN_FINDER_LABEL })).not.toBeInTheDocument();
  });

  it("surfaces an unacknowledged recovered session as a warning card and dismisses it", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue(IDLE_STATUS);
    mockRecoveredList.mockResolvedValue([
      {
        sessionFolder: "/Users/alice/Movies/keeper/keeper-rec recovered",
        screenSegmentCount: 2,
        title: null,
        totalBytes: 200_000_000,
      },
    ]);
    render(<RecordingPane />);

    const card = await screen.findByText(/A recording was interrupted; 2 segments were saved/);
    // The bridge-degraded warning edge (the bridge-card recipe).
    const cardRoot = card.closest("[data-slot='card']");
    expect(cardRoot?.className).toContain("border-bridge-degraded/50");

    fireEvent.click(screen.getByRole("button", { name: RECOVERY_DISMISS_LABEL }));
    // Latched in the Rust seen-set + removed from the surface.
    await waitFor(() =>
      expect(mockRecoveredAck).toHaveBeenCalledWith(
        "/Users/alice/Movies/keeper/keeper-rec recovered",
      ),
    );
    await waitFor(() =>
      expect(screen.queryByText(/A recording was interrupted/)).not.toBeInTheDocument(),
    );
  });

  it("a remounted pane paints the folder the rename moved the session to", async () => {
    // Story 40.4: `recording_retitle` moves the folder on disk but leaves the
    // Rust session snapshot naming the path the session finalized at, and the
    // Recording view is unmounted outright on every primary-view switch. The
    // move must therefore outlive the card that made it — otherwise the next
    // mount re-adopts a dead path, re-issues a failing summary fetch, and
    // points Reveal in Finder at a folder that no longer exists.
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({ ...RECORDING_STATUS, state: "finalized" });
    const { unmount } = render(<RecordingPane />);

    expect(await screen.findByText(/Saved 3 segments · 412 MB/)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_EDIT_TESTID));
    fireEvent.change(screen.getByTestId(SUMMARY_RETITLE_FIELD_TESTID), {
      target: { value: "Standup" },
    });
    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_SAVE_TESTID));
    await waitFor(() =>
      expect(mockRetitle).toHaveBeenCalledWith(RECORDING_STATUS.outputPath, "Standup"),
    );
    await waitFor(() =>
      expect(screen.getByTestId(SUMMARY_FOLDER_TESTID).textContent).toBe(MOVED_FOLDER),
    );

    // ⌘1 and back.
    unmount();
    mockSummary.mockResolvedValue(MOVED_SUMMARY);
    render(<RecordingPane />);

    await waitFor(() =>
      expect(screen.getByTestId(SUMMARY_FOLDER_TESTID).textContent).toBe(MOVED_FOLDER),
    );
    // The summary is re-fetched for the live path, never the invalidated one.
    expect(mockSummary).toHaveBeenCalledWith(MOVED_FOLDER);
    expect(screen.queryByText(RECORDING_STATUS.outputPath ?? "")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: REVEAL_IN_FINDER_LABEL }));
    await waitFor(() => expect(mockReveal).toHaveBeenCalledWith(MOVED_FOLDER));
  });

  it("a renamed in-app-recovered session still renders exactly once", async () => {
    // The de-dup between the in-app `recovered` terminal card and the disk scan
    // is by folder, and a rename changes it on one side before the other.
    const OTHER_FOLDER = "/Users/alice/Movies/keeper/keeper-rec 2026-07-18 09.00.00";
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({ ...RECORDING_STATUS, state: "recovered" });
    mockRecoveredList.mockResolvedValue([
      {
        sessionFolder: RECORDING_STATUS.outputPath ?? "",
        screenSegmentCount: 3,
        title: null,
        totalBytes: 412_000_000,
      },
    ]);
    render(<RecordingPane />);

    // One card: the scan's entry is the session the terminal already shows.
    await waitFor(() => expect(screen.getAllByTestId(SUMMARY_FOLDER_TESTID)).toHaveLength(1));

    // The re-scan the rename fires sees the session at its new path, plus an
    // unrelated orphan — whose appearance proves the re-scan has landed.
    mockRecoveredList.mockResolvedValue([
      MOVED_SUMMARY,
      {
        sessionFolder: OTHER_FOLDER,
        screenSegmentCount: 1,
        title: null,
        totalBytes: 1_000_000,
      },
    ]);
    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_EDIT_TESTID));
    fireEvent.change(screen.getByTestId(SUMMARY_RETITLE_FIELD_TESTID), {
      target: { value: "Standup" },
    });
    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_SAVE_TESTID));

    await screen.findByText(OTHER_FOLDER);
    expect(screen.getAllByTestId(SUMMARY_FOLDER_TESTID).map((node) => node.textContent)).toEqual([
      MOVED_FOLDER,
      OTHER_FOLDER,
    ]);
  });

  it("dismissing a renamed recovery card latches its new path and survives the re-scan", async () => {
    const ORPHAN: RecordingSummaryVm = {
      sessionFolder: "/Users/alice/Movies/keeper/keeper-rec recovered",
      screenSegmentCount: 2,
      title: null,
      totalBytes: 200_000_000,
    };
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue(IDLE_STATUS);
    mockRecoveredList.mockResolvedValue([ORPHAN]);
    render(<RecordingPane />);
    await screen.findByText(ORPHAN.sessionFolder);

    // Hold the re-scan the rename fires, so the dismissal happens while it is
    // still in flight — the ordering that used to resurrect the card.
    let landRescan!: (list: RecordingSummaryVm[]) => void;
    mockRecoveredList.mockReturnValueOnce(
      new Promise<RecordingSummaryVm[]>((resolve) => {
        landRescan = resolve;
      }),
    );

    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_EDIT_TESTID));
    fireEvent.change(screen.getByTestId(SUMMARY_RETITLE_FIELD_TESTID), {
      target: { value: "Standup" },
    });
    fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_SAVE_TESTID));
    await waitFor(() =>
      expect(screen.getByTestId(SUMMARY_FOLDER_TESTID).textContent).toBe(MOVED_FOLDER),
    );

    fireEvent.click(screen.getByRole("button", { name: RECOVERY_DISMISS_LABEL }));
    // The latch lands on the folder whose manifest still loads. The pre-rename
    // path loads nothing, so latching there dismisses nothing at all.
    await waitFor(() => expect(mockRecoveredAck).toHaveBeenCalledWith(MOVED_FOLDER));
    expect(mockRecoveredAck).not.toHaveBeenCalledWith(ORPHAN.sessionFolder);

    // The held re-scan lands, still listing the session at its new path.
    await act(async () => {
      landRescan([MOVED_SUMMARY]);
    });
    expect(screen.queryByTestId(SUMMARY_FOLDER_TESTID)).not.toBeInTheDocument();
  });

  it("a failed start surfaces the banner error variant (not a header note)", async () => {
    // Story 18.4: the failed note moved from the pane header into the banner's
    // error variant — one surface, with Restart + Dismiss beside the reason.
    mockFetch.mockResolvedValue(GRANTED);
    mockStart.mockRejectedValue({ message: "keeper-rec could not spawn" });
    render(<RecordingPane />);

    const startButton = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Recording failed — keeper-rec could not spawn",
    );
    expect(screen.getByRole("button", { name: BANNER_RESTART_LABEL })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: BANNER_DISMISS_LABEL })).toBeInTheDocument();
  });

  it("a failed session's banner shows the Rust-reported reason (poll path)", async () => {
    // A mid-session fault lands on the polled snapshot: failed + error.
    mockFetch.mockResolvedValue(GRANTED);
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "failed",
      error: "keeper-rec exited unexpectedly",
    });
    render(<RecordingPane />);

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Recording failed — keeper-rec exited unexpectedly",
    );
  });

  it("Restart re-invokes Start with the current capture selections (Story 18.4)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStart.mockRejectedValue({ message: "keeper-rec could not spawn" });
    render(<RecordingPane />);

    const startButton = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);

    const restart = await screen.findByRole("button", { name: BANNER_RESTART_LABEL });
    mockStart.mockResolvedValue({ ...RECORDING_STATUS, sessionId: "a-session", linked: false });
    // Keep the 1 s poll on the live snapshot too, so the fresh session stays
    // rendered while the assertions below run.
    mockStatus.mockResolvedValue(RECORDING_STATUS);
    fireEvent.click(restart);

    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(2));
    // Restart reads the same capture stores the Start button does, so within
    // one mount it carries the identical target/audio/mic tuple the first Start
    // sent (default target, system audio on, mic off) — and, reading the stores
    // rather than a per-mount ref, it survives a view remount too.
    expect(mockStart.mock.calls[1]).toEqual(mockStart.mock.calls[0]);
    // The error surfaces clear: the banner is back to the live variant (Stop
    // present, Restart gone).
    expect(await screen.findByRole("button", { name: STOP_RECORDING_LABEL })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: BANNER_RESTART_LABEL })).not.toBeInTheDocument();
  });

  it("Restart uses the current store selection even across a view remount (Story 18.4)", async () => {
    // The regression this guards: a fault, then the user leaves and reopens the
    // Recording view (the hook remounts, its local state resets) and clicks
    // Restart. Restart must record the user's chosen source + mic + webcam —
    // read live from the remount-surviving stores — never silently revert to
    // the main-display / mic-off / webcam-off defaults.
    mockFetch.mockResolvedValue(GRANTED);
    // A non-default selection sitting in the stores (they outlive a remount).
    const chosenTarget = { kind: "display", displayId: 2 } as const;
    selectRecordingTarget(chosenTarget);
    setMicEnabled(true);
    setWebcamEnabled(true);
    // The remounted view adopts the ALREADY-failed session from Rust — no Start
    // ran this mount, so a per-mount arg ref would have nothing to replay.
    mockStatus.mockResolvedValue({
      ...RECORDING_STATUS,
      state: "failed",
      error: "keeper-rec exited unexpectedly",
    });
    render(<RecordingPane />);

    fireEvent.click(await screen.findByRole("button", { name: BANNER_RESTART_LABEL }));

    // The chosen display + mic-on + webcam-on reach recording_start — not
    // the defaults.
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart).toHaveBeenLastCalledWith(chosenTarget, true, true, null, true, null, {
      title: undefined,
      participants: undefined,
      note: undefined,
    });
  });

  it("Dismiss acknowledges the failed session back to idle (Story 18.4)", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    mockStart.mockRejectedValue({ message: "keeper-rec could not spawn" });
    render(<RecordingPane />);

    const startButton = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    await waitFor(() => expect(startButton).toBeEnabled());
    fireEvent.click(startButton);

    fireEvent.click(await screen.findByRole("button", { name: BANNER_DISMISS_LABEL }));
    await waitFor(() => expect(mockAcknowledge).toHaveBeenCalledTimes(1));

    // The returned idle snapshot is adopted: the banner clears and the idle
    // Start affordance is back.
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeInTheDocument();
  });
});

describe("RecordingPane — the way across to Notes (Story 45.19, FR-197)", () => {
  const RECORDINGS_SPACE: NoteSpaceVm = {
    id: "spaces/2026-08-09-recordings.md",
    name: "Recordings",
    vaultId: "v1",
    vaultName: "Recordings vault",
    defaultKey: "recordings",
    query: "is:recording",
    sort: "modified desc",
    sortEffective: "modified desc",
    limit: 0,
    icon: null,
    order: 0,
    folder: null,
    template: null,
    warnings: [],
    error: null,
    updatedMs: null,
    pinned: false,
    ttlHours: null,
    expiresMs: null,
    expiryPhrase: "",
    text: null,
    parent: null,
    leafName: "Recordings",
    depth: 0,
    descendants: 0,
    restore: {
      tagTerms: {},
      flags: ["recording"],
      origin: null,
      text: null,
      sort: null,
      opaque: false,
    },
  };

  /** A space the USER named "Recordings" — no `keeper.default`, so not it. */
  const IMPOSTOR: NoteSpaceVm = {
    ...RECORDINGS_SPACE,
    id: "spaces/2026-08-09-mine.md",
    defaultKey: null,
  };

  beforeEach(() => {
    // Hydrated directly: the pane's own boot path only needs the mirror to have
    // an active vault, and driving it through `notesVaults`/`notesVaultActive`
    // would test the hydration helper rather than this button.
    notesVaultsStore.setState({
      vaults: [{ id: "v1" } as unknown as NoteVaultVm],
      activeVaultId: "v1",
      hydrated: true,
      error: null,
    });
    vi.mocked(notesSpaces).mockReset();
    vi.mocked(notesSpaces).mockResolvedValue({
      rows: [],
      vaults: [{ vaultId: "v1", vaultName: "Recordings vault", available: true, reason: "" }],
    });
    vi.mocked(notesSpaceTouch).mockReset().mockResolvedValue(RECORDINGS_SPACE);
    primaryViewStore.getState().setView("recording");
    resetNotesFiltersStoreForTest();
  });

  afterEach(() => {
    resetNotesVaultsStoreForTest();
  });

  it("offers the space, named as the user named it, and goes there", async () => {
    vi.mocked(notesSpaces).mockResolvedValue({
      rows: [{ ...RECORDINGS_SPACE, name: "Sessions", leafName: "Sessions" }],
      vaults: [{ vaultId: "v1", vaultName: "Recordings vault", available: true, reason: "" }],
    });
    render(<RecordingPane />);

    const button = await screen.findByTestId(RECORDINGS_SPACE_TESTID);
    // Asserted on the CALL too: a button that asked a different vault for its
    // spaces would offer a space this vault does not have.
    expect(notesSpaces).toHaveBeenCalledWith("v1");
    // A renamed default keeps its identity (AD-79) and the label follows the
    // rename — a button saying "Recordings" for a space the sidebar calls
    // "Sessions" is a button about somewhere else.
    expect(button).toHaveTextContent(recordingsSpaceLabel("Sessions"));

    fireEvent.click(button);
    expect(primaryViewStore.getState().view).toBe("notes");
    await waitFor(() =>
      expect(notesFiltersStore.getState().scope).toMatchObject({
        kind: "space",
        spaces: [expect.objectContaining({ id: RECORDINGS_SPACE.id })],
      }),
    );
    expect(notesFiltersStore.getState().flags).toContain("recording");
  });

  it("offers nothing when the vault has no Recordings space, whatever its spaces are called", async () => {
    // TWO spaces, and one of them is the user's own space NAMED "Recordings":
    // a link decided by name would light up here and take the user to somebody
    // else's saved query. The identity is `keeper.default`.
    vi.mocked(notesSpaces).mockResolvedValue({
      rows: [
        { ...RECORDINGS_SPACE, id: "spaces/inbox.md", name: "Inbox", defaultKey: "inbox" },
        IMPOSTOR,
      ],
      vaults: [{ vaultId: "v1", vaultName: "Recordings vault", available: true, reason: "" }],
    });
    render(<RecordingPane />);

    await waitFor(() => expect(notesSpaces).toHaveBeenCalled());
    expect(screen.queryByTestId(RECORDINGS_SPACE_TESTID)).not.toBeInTheDocument();
  });

  it("offers nothing when no vault is active", async () => {
    resetNotesVaultsStoreForTest();
    notesVaultsStore.setState({ vaults: [], activeVaultId: null, hydrated: true, error: null });
    render(<RecordingPane />);

    await waitFor(() =>
      expect(screen.getByRole("button", { name: START_RECORDING_LABEL })).toBeInTheDocument(),
    );
    expect(screen.queryByTestId(RECORDINGS_SPACE_TESTID)).not.toBeInTheDocument();
    expect(notesSpaces).not.toHaveBeenCalled();
  });

  it("offers nothing when the space list cannot be read", async () => {
    vi.mocked(notesSpaces).mockRejectedValue(new Error("no vault on disk"));
    render(<RecordingPane />);

    await waitFor(() => expect(notesSpaces).toHaveBeenCalled());
    expect(screen.queryByTestId(RECORDINGS_SPACE_TESTID)).not.toBeInTheDocument();
  });
});

describe("RecordingPane — a form filled by 'record another like this' (Story 45.19)", () => {
  beforeEach(() => {
    recordingMetaStore.setState({ fields: EMPTY_META_FIELDS, last: null });
  });

  afterEach(() => {
    recordingMetaStore.setState({ fields: EMPTY_META_FIELDS, last: null });
  });

  it("shows the copied values and leaves the recorder STOPPED until Start is pressed", async () => {
    mockFetch.mockResolvedValue(GRANTED);
    // Exactly what the note's action writes into the store.
    recordingMetaStore.getState().setFields({
      title: "Standup",
      participants: "Ada, Grace",
      note: "weekly",
      tags: "standup, q3",
      custom: [
        { name: "Ticket", value: "KPR-1" },
        { name: "Room", value: "Blue" },
      ],
    });

    render(<RecordingPane />);

    // The form carries every field...
    const start = await screen.findByRole("button", { name: START_RECORDING_LABEL });
    expect(screen.getByLabelText(META_TITLE_LABEL)).toHaveValue("Standup");
    expect(screen.getByLabelText(META_PARTICIPANTS_LABEL)).toHaveValue("Ada, Grace");
    expect(screen.getByLabelText(META_NOTE_LABEL)).toHaveValue("weekly");
    expect(screen.getByLabelText(META_TAGS_LABEL)).toHaveValue("standup, q3");
    expect(screen.getAllByLabelText(META_CUSTOM_NAME_LABEL)).toHaveLength(2);

    // ...and the RECORDER is untouched. Asserted on the recorder's own state,
    // not on the form's: a filled form beside a session that already began is
    // the exact failure "never auto-start" names.
    expect(mockStart).not.toHaveBeenCalled();
    expect(start).toBeEnabled();
    expect(screen.queryByRole("button", { name: STOP_RECORDING_LABEL })).not.toBeInTheDocument();

    // Only now, on a deliberate press, and with the values that were filled in.
    fireEvent.click(start);
    await waitFor(() => expect(mockStart).toHaveBeenCalledTimes(1));
    expect(mockStart.mock.calls[0]?.[6]).toEqual({
      title: "Standup",
      participants: "Ada, Grace",
      note: "weekly",
      tags: "standup, q3",
      custom: [
        { name: "Ticket", value: "KPR-1" },
        { name: "Room", value: "Blue" },
      ],
    });
  });
});
