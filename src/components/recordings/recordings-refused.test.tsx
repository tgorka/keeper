/**
 * `New Recording` that Rust refuses (all-in-river Epic 3, Story 3.3, E03-REQ-07), by the way in, with the
 * real feed and on the real stone: why it did not begin stands from Rust's answer until the next attempt,
 * until the session it speaks of ends or until the stone is left, and is said once, where it can be seen.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

const device = vi.hoisted(() => ({
  recordingStart: vi.fn(),
  recordingStatus: vi.fn(),
  recordingAcknowledge: vi.fn(),
  recordingCaptureSourcesGet: vi.fn(async () => null),
  recordingAudioSetup: vi.fn(),
  recordingAudioStart: vi.fn(),
  recordingSessionMeta: vi.fn(async () => null),
  recordingDestinationProfiles: vi.fn(),
  searchRecordings: vi.fn(),
  recordingsInDrives: vi.fn(async () => []),
  recordingsSorted: vi.fn(async () => ({ sorted: false, stay: true, drives: [], unread: false })),
  recordingsReconcileNow: vi.fn(async () => true),
  listenRecordingsReconciled: vi.fn(async () => () => {}),
  listenRecordingRemoved: vi.fn(async () => () => {}),
  filesReadonlyRoots: vi.fn(async () => []),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...device,
}));

import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { RecordingStatusVm } from "@/lib/ipc/client";
import { openRecording } from "@/lib/open-recording";
import { giveSettings, offerSettings } from "@/lib/places/module-settings";
import { publishedStore, showPlaces } from "@/lib/places/published";
import { IDLE_POLL_MS, RecordingsPlace } from "@/lib/places/recordings";
import { RecordingsCreate } from "@/lib/places/recordings-create";
import { recordingsHere } from "@/lib/places/recordings-here";
import { resetRequestedPlaceForTest, useRequestedPlace } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

const ID = "recordings";
const NOW = Date.UTC(2026, 11, 22, 14, 0);
const ROOT = "/home/ada/tgdrive/recordings";
const status = (parts: Partial<RecordingStatusVm>): RecordingStatusVm => ({
  ...IDLE_RECORDING_STATUS,
  ...parts,
});
const runs = (folder: string) =>
  status({
    state: "recording",
    startedAtEpochMs: NOW,
    outputPath: `${ROOT}/2026/${folder}`,
    clock: { recordedMs: 0, runningSinceEpochMs: NOW, canPause: true },
  });
const SAVING = "The last recording is still being saved.";
const RUNNING = "A recording is already running.";
const WHY = "The microphone could not be opened.";
/** As Rust writes it: without the capital and the full stop. */
const asRust = (text: string) => ({
  code: "internal",
  message: text[0].toLowerCase() + text.slice(1, -1),
});

const PLACES = new Map();
/** The published place on the stone, as the map draws it, and the map that goes where it is asked to. */
function Host({ covered = false, gone = false }) {
  const place = useStore(publishedStore, ({ places }) => places.find(({ id }) => id === ID));
  if (place !== undefined) PLACES.set(ID, place);
  useRequestedPlace(PLACES, async () => true, false);
  return (
    <div inert={covered}>
      <ul>
        {place !== undefined && !gone && (
          <PlaceStone
            place={place}
            bounds={{ left: 400, top: 160, width: 615, height: 540 }}
            cutout="outcrop-water"
            onlyFresh={false}
            onOnlyFresh={() => {}}
            pin={null}
            returnedTo={null}
            onRow={() => {}}
            onTarget={() => {}}
            driveOf={() => undefined}
          />
        )}
      </ul>
    </div>
  );
}
const Drawn = (props: { covered?: boolean; gone?: boolean }) => (
  <>
    <RecordingsPlace at={[]} />
    <RecordingsCreate at={[]} />
    <Host {...props} />
  </>
);

let session: RecordingStatusVm;
const said = vi.spyOn(toast, "message");
const pass = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(0);
  });
const alerts = () => screen.queryAllByRole("alert").map((alert) => alert.textContent);
const press = async (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name }));
  await pass(0);
};
/** From the palette, the menu or the tray. */
const newRecording = async () => {
  act(() => void openRecording("new"));
  await pass(0);
};

beforeEach(() => {
  vi.useFakeTimers({ now: NOW });
  session = IDLE_RECORDING_STATUS;
  device.recordingStatus.mockImplementation(async () => ({ ...session }));
  device.recordingStart.mockReset().mockRejectedValue(asRust(SAVING));
  device.recordingAudioStart.mockReset();
  device.recordingAcknowledge.mockImplementation(async () => {
    session = IDLE_RECORDING_STATUS;
    return session;
  });
  device.recordingAudioSetup.mockResolvedValue({
    available: true,
    sentence: null,
    systemAudio: false,
    sources: [{ id: "mic-1", name: "Built-in microphone", default: true }],
    destinations: [
      {
        profileId: "files-tg",
        domain: "tgdrive",
        drive: "main",
        name: "main",
        folder: "recordings",
      },
    ],
    lastProfileId: "files-tg",
  });
  device.recordingDestinationProfiles.mockResolvedValue([
    { id: "files-tg", name: "main", recordingsRoot: ROOT, subfolder: "recordings" },
  ]);
  device.searchRecordings.mockResolvedValue({
    rows: [
      {
        sessionId: "walk",
        relativePath: "2026/walk",
        absolutePath: `${ROOT}/2026/walk`,
        title: "Walk",
        startedTs: NOW - 86_400_000,
        endedTs: NOW - 86_340_000,
        durationMs: 60_000,
        totalBytes: 1_000,
        durability: "local",
        tags: [],
        playablePath: `${ROOT}/2026/walk/audio-0001.m4a`,
        transcript: null,
        transcribable: false,
      },
    ],
    total: 1,
  });
  resetCoreClientForTest({
    call: async () => ({ domains: [] }),
    watch: () => ({ started: Promise.resolve(), stop() {} }),
  } as unknown as CoreClient);
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, recording: true },
    hydrated: true,
  });
  homeStore.setState({ home: null });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: RIVER_VIEW });
  resetRequestedPlaceForTest();
  offerSettings([ID]);
  showPlaces([ID]);
  said.mockClear();
});
afterEach(() => {
  cleanup();
  PLACES.clear();
  offerSettings([]);
  showPlaces([]);
  resetRequestedPlaceForTest();
  resetCoreClientForTest();
  primaryViewStore.setState({ view: "inbox" });
  vi.useRealTimers();
});

describe("why a recording did not begin", () => {
  it("stands on the stone until another one is asked for, and not beside the one that then runs", async () => {
    render(<Drawn />);
    await pass(0);
    await newRecording();
    expect(alerts()).toEqual([SAVING]);
    await pass(IDLE_POLL_MS * 3);
    expect(alerts()).toEqual([SAVING]);

    device.recordingStart.mockImplementation(async () => {
      session = runs("harbor");
      return session;
    });
    await newRecording();
    await pass(1_000);
    expect(screen.getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
    expect(alerts()).toEqual([]);
    expect(said).not.toHaveBeenCalled();
  });

  it("stands while the one that was in its way runs, and no longer", async () => {
    render(<Drawn />);
    await pass(0);
    // From a hotkey, a moment ago: the stone has not seen it yet.
    session = runs("elsewhere");
    device.recordingStart.mockRejectedValue(asRust(RUNNING));
    await newRecording();
    expect(alerts()).toEqual([RUNNING]);
    await pass(3_000);
    expect(screen.getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
    expect(alerts()).toEqual([RUNNING]);
    session = status({ ...session, state: "finalized", clock: undefined });
    await pass(1_000);
    expect(alerts()).toEqual([]);
  });

  it("goes as one begins that was asked for where nobody told the stone", async () => {
    render(<Drawn />);
    await pass(0);
    await newRecording();
    session = runs("from-a-hotkey");
    await pass(IDLE_POLL_MS);
    expect(screen.getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
    expect(alerts()).toEqual([]);
  });

  it("is said while the stone asks for a title and a drive, and goes as that one is started", async () => {
    render(<Drawn />);
    await pass(0);
    await press("New recording");
    await newRecording();
    expect(screen.getByRole("textbox", { name: "Title" })).toBeInTheDocument();
    expect(alerts()).toEqual([SAVING]);
    device.recordingAudioStart.mockReturnValue(new Promise(() => {}));
    await press("Start");
    expect(device.recordingAudioStart).toHaveBeenCalledOnce();
    expect(alerts()).toEqual([]);
  });

  it("is said while the stone shows its Settings, and is not said anew as they close", async () => {
    render(<Drawn />);
    await pass(0);
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    act(() => giveSettings(ID, { settings: [], links: [], lead: "Settings of it" }));
    await pass(0);
    await newRecording();
    expect(screen.getByText("Settings of it")).toBeInTheDocument();
    expect(alerts()).toEqual([SAVING]);
    const alert = screen.getByRole("alert");
    await press("Done");
    expect(screen.queryByText("Settings of it")).toBeNull();
    expect(screen.getByRole("alert")).toBe(alert);
  });

  it("is said while the stone shows Find, opened while Rust still thought about it", async () => {
    let refuse = (_raw: unknown) => {};
    device.recordingStart.mockReturnValue(
      new Promise((_, no) => {
        refuse = no;
      }),
    );
    render(<Drawn />);
    await pass(0);
    await newRecording();
    await press("Find");
    expect(screen.getByText("Recordings › Find")).toBeInTheDocument();
    refuse(asRust(SAVING));
    await pass(0);
    expect(screen.getByText("Recordings › Find")).toBeInTheDocument();
    expect(alerts()).toEqual([SAVING]);
  });

  it("is said once where the recorder failed before its first sound, which the session says as well", async () => {
    device.recordingStart.mockImplementation(async () => {
      session = status({ state: "preflight", outputPath: `${ROOT}/2026/harbor` });
      throw asRust(WHY);
    });
    render(<Drawn />);
    await pass(0);
    await newRecording();
    expect(screen.getAllByText(WHY)).toHaveLength(1);
    const alert = screen.getByRole("alert");
    // Rust marks the session a moment after it answered the start.
    session = status({ state: "failed", error: asRust(WHY).message });
    await pass(1_000);
    expect(screen.getByText("Not saved")).toBeInTheDocument();
    expect(screen.getAllByText(WHY)).toHaveLength(1);
    expect(screen.getByRole("alert")).toBe(alert);
    await press("Dismiss");
    await pass(1_000);
    expect(screen.queryByText(WHY)).toBeNull();
  });

  it("is said by the session that failed for whoever comes back to the stone", async () => {
    device.recordingStart.mockImplementation(async () => {
      session = status({ state: "failed", error: asRust(WHY).message });
      throw asRust(WHY);
    });
    const { rerender } = render(<Drawn />);
    await pass(0);
    await newRecording();
    await pass(1_000);
    rerender(<Drawn gone />);
    await pass(0);
    expect(recordingsHere.getState().refused).toBeNull();
    rerender(<Drawn />);
    await pass(0);
    expect(alerts()).toEqual([]);
    expect(screen.getAllByText(WHY)).toHaveLength(1);
  });

  it("goes as the stone is left, also from a question", async () => {
    const { rerender } = render(<Drawn />);
    await pass(0);
    await press("New recording");
    await newRecording();
    expect(alerts()).toEqual([SAVING]);
    rerender(<Drawn gone />);
    await pass(0);
    rerender(<Drawn />);
    await pass(0);
    expect(alerts()).toEqual([]);
  });

  it("is a notice where the stone is in the page and under an opened recording", async () => {
    render(<Drawn covered />);
    await pass(0);
    await newRecording();
    expect(said).toHaveBeenCalledExactlyOnceWith(SAVING);
    expect(document.querySelector(".place-stone-refusal")).toBeNull();
  });
});
