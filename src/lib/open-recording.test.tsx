/**
 * Recording from anywhere in keeper (all-in-river Epic 3, Story 3.3, E03-REQ-07): what is recorded is what
 * the person chose, wherever they land; and nothing starts where they stay or do not arrive.
 */
import { act, renderHook } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  recordingStart: vi.fn(),
  recordingStatus: vi.fn(),
  recordingCaptureSourcesGet: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...ipc,
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { dispatchPaletteAction } from "@/components/command-palette/actions";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { IDLE_RECORDING_STATUS, useRecordingSession } from "@/hooks/use-recording-session";
import { openRecording } from "@/lib/open-recording";
import { forgetRecordingsHere, recordingsHere } from "@/lib/places/recordings-here";
import { resetRequestedPlaceForTest, useRequestedPlace } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import {
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { recordingAudioStore } from "@/lib/stores/recording-audio";
import {
  ensureCaptureSourcesHydrated,
  resetCaptureSourcesForTest,
} from "@/lib/stores/recording-capture-sources";
import { resetRecordingMicForTest, setMicDeviceId } from "@/lib/stores/recording-mic";
import { resetRecordingSourceForTest, selectRecordingTarget } from "@/lib/stores/recording-source";
import { resetRecordingWebcamForTest, setCameraDeviceId } from "@/lib/stores/recording-webcam";
import { homeVm } from "@/test/home-vm";

const PLACES = new Map([["recordings", { id: "recordings", folders: [] } as unknown as PlaceVm]]);
const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true, recording: true };
const STARTED = {
  ...IDLE_RECORDING_STATUS,
  state: "recording" as const,
  sessionId: "s1",
  linked: false,
  outputPath: "/rec/s1",
};
const SAFARI = { kind: "application", pid: 501, bundleId: "org.example.browser" } as const;
/** What the Recording view's own start sends for {@link chooseAScreen}. */
const A_SCREEN = [SAFARI, false, true, "mic-1", true, "cam-1"];
/** As where the Recording view stood once: the stored answer has reached the switches. */
async function chooseAScreen() {
  ipc.recordingCaptureSourcesGet.mockResolvedValue({
    systemAudio: false,
    microphone: true,
    camera: true,
  });
  await ensureCaptureSourcesHydrated();
  selectRecordingTarget(SAFARI);
  setMicDeviceId("mic-1");
  setCameraDeviceId("cam-1");
}

let goPlace = vi.fn(async (_id: string, _how?: { own?: boolean }) => true);
/** The map of this window, which goes where it is asked to; `false`: the person stayed in an open file. */
function map(went = true) {
  goPlace = vi.fn(async () => went);
  return renderHook(() => useRequestedPlace(PLACES, goPlace, false));
}
const settled = () => act(async () => {});
const view = () => primaryViewStore.getState().view;

beforeEach(async () => {
  resetRequestedPlaceForTest();
  forgetRecordingsHere();
  ipc.recordingStart.mockReset().mockResolvedValue(STARTED);
  ipc.recordingStatus.mockReset().mockResolvedValue(IDLE_RECORDING_STATUS);
  capabilitiesStore.getState().applySnapshot(DESKTOP);
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  riverFailureStore.getState().setFailed(false);
  resetCaptureSourcesForTest();
  resetRecordingSourceForTest();
  resetRecordingMicForTest();
  resetRecordingWebcamForTest();
  recordingAudioStore.setState({ systemAudioEnabled: true });
  recordingsHere.setState({ stands: true });
  primaryViewStore.setState({ view: RIVER_VIEW });
});
afterEach(() => {
  resetRequestedPlaceForTest();
  forgetRecordingsHere();
  primaryViewStore.setState({ view: "inbox" });
});

describe("New Recording", () => {
  it("starts on the Recordings stone what it would have started in the view, and hands it to the stone", async () => {
    await chooseAScreen();
    const { unmount } = map();
    await act(() => dispatchPaletteAction("recording-start", null));
    await settled();
    expect(view()).toBe(RIVER_VIEW);
    expect(goPlace).toHaveBeenCalledExactlyOnceWith("recordings", { own: true });
    expect(ipc.recordingStart).toHaveBeenCalledOnce();
    expect(ipc.recordingStart.mock.calls[0]).toEqual(A_SCREEN);
    expect(recordingsHere.getState()).toMatchObject({ awaited: 1, started: STARTED });
    unmount();

    // The same press where there is no such place.
    ipc.recordingStart.mockClear();
    recordingsHere.setState({ stands: false });
    await act(() => dispatchPaletteAction("recording-start", null));
    expect(view()).toBe("recording");
    expect(ipc.recordingStart.mock.calls).toEqual([A_SCREEN]);
  });

  it("sends every switch as the person has it, and what nobody answered to Rust", async () => {
    const { unmount } = map();
    openRecording("new");
    await settled();
    expect(ipc.recordingStart.mock.calls[0]).toEqual([
      { kind: "display", displayId: null },
      undefined,
      undefined,
      null,
      undefined,
      null,
    ]);
    unmount();
  });

  it("records what was chosen at the press, though it is another by the time they arrive", async () => {
    let arrive = (_went: boolean) => {};
    const { unmount } = renderHook(() =>
      useRequestedPlace(PLACES, () => new Promise<boolean>((went) => (arrive = went)), false),
    );
    await chooseAScreen();
    openRecording("new");
    await settled();
    expect(ipc.recordingStart).not.toHaveBeenCalled();
    selectRecordingTarget({ kind: "audioOnly" });
    setMicDeviceId("mic-2");
    arrive(true);
    await settled();
    expect(ipc.recordingStart.mock.calls).toEqual([A_SCREEN]);
    unmount();
  });

  it("starts nothing where the person stays in an open file, or the way to the stone fails", async () => {
    const stayed = map(false);
    openRecording("new");
    await settled();
    expect(goPlace).toHaveBeenCalledOnce();
    expect(ipc.recordingStart).not.toHaveBeenCalled();
    stayed.unmount();

    const failed = renderHook(() =>
      useRequestedPlace(PLACES, () => Promise.reject(new Error("no frame")), false),
    );
    openRecording("new");
    await settled();
    failed.unmount();
    expect(ipc.recordingStart).not.toHaveBeenCalled();
    expect(recordingsHere.getState()).toMatchObject({ awaited: 0, started: null });
  });

  it.each([
    ["the stone", true, RIVER_VIEW],
    ["the view", false, "recording" as PrimaryView],
  ])("starts nothing before a room with unsaved work lets go, on the way to %s", async (_, stands, lands) => {
    recordingsHere.setState({ stands });
    const { unmount } = map();
    let go = () => {};
    const release = holdViewDoor((next) => {
      go = next;
    });
    try {
      primaryViewStore.setState({ view: "notes" });
      openRecording("new");
      await settled();
      // They were asked, and they stay for as long as they do not answer.
      expect(view()).toBe("notes");
      expect(ipc.recordingStart).not.toHaveBeenCalled();
      act(() => go());
      await settled();
      expect(view()).toBe(lands);
      expect(ipc.recordingStart).toHaveBeenCalledOnce();
    } finally {
      release();
      unmount();
    }
  });

  it("goes to the view as before without a healthy desktop River", async () => {
    const without: [string, () => void][] = [
      ["failed", () => riverFailureStore.getState().setFailed(true)],
      ["hidden", () => homeStore.setState({ home: homeVm({ hiddenViews: ["journey"] }) })],
      ["a phone", () => capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES)],
    ];
    for (const [why, take] of without) {
      riverFailureStore.getState().setFailed(false);
      homeStore.setState({ home: null });
      capabilitiesStore.getState().applySnapshot(DESKTOP);
      primaryViewStore.setState({ view: "inbox" });
      ipc.recordingStart.mockClear();
      take();
      openRecording("new");
      await settled();
      expect([why, view()]).toEqual([why, "recording"]);
      expect(ipc.recordingStart, why).toHaveBeenCalledOnce();
      expect(recordingsHere.getState().awaited, why).toBe(0);
    }
  });

  it("starts nothing where Recording is hidden", async () => {
    homeStore.setState({ home: homeVm({ hiddenViews: ["recording"] }) });
    expect(openRecording("new")).toBe(false);
    await act(() => dispatchPaletteAction("recording-start", null));
    await settled();
    expect(view()).toBe(RIVER_VIEW);
    expect(ipc.recordingStart).not.toHaveBeenCalled();
  });

  describe("that is refused", () => {
    const REFUSED = "the last recording is still being saved";
    const said = vi.spyOn(toast, "message");
    beforeEach(() => {
      said.mockClear();
      ipc.recordingStart.mockRejectedValue({ code: "internal", message: REFUSED });
    });
    /** Its own stone stands in the river, which this test does not draw. */
    const onItsStone = () => {
      const stone = document.createElement("div");
      stone.dataset.placeStone = "recordings";
      document.body.append(stone);
      return () => stone.remove();
    };

    it("is said on the stone they landed on, in Rust's words, and no more once another one is asked for", async () => {
      const gone = onItsStone();
      const { unmount } = map();
      openRecording("new");
      await settled();
      const refused = { text: "The last recording is still being saved." };
      expect(recordingsHere.getState()).toMatchObject({ awaited: 1, started: null, refused });
      expect(said).not.toHaveBeenCalled();
      ipc.recordingStart.mockResolvedValue(STARTED);
      openRecording("new");
      await settled();
      expect(recordingsHere.getState()).toMatchObject({ started: STARTED, refused: null });
      unmount();
      gone();
    });

    it("is said where they are by then, when they left the stone or landed in the view", async () => {
      const { unmount } = map();
      openRecording("new");
      await settled();
      expect(said).toHaveBeenLastCalledWith("The last recording is still being saved.");
      unmount();

      recordingsHere.setState({ stands: false });
      openRecording("new");
      await settled();
      expect(view()).toBe("recording");
      await vi.waitFor(() => expect(said).toHaveBeenCalledTimes(2));
      expect(recordingsHere.getState().refused).toBeNull();
    });

    it("is said by the Recording view alone where the recorder failed before its first sound", async () => {
      recordingsHere.setState({ stands: false });
      // The view stands and has asked once: while none runs it asks nobody.
      const { result, unmount } = renderHook(() => useRecordingSession());
      await settled();
      expect(result.current.status.state).toBe("idle");
      const failed = { ...IDLE_RECORDING_STATUS, state: "failed" as const, error: REFUSED };
      // Rust marks the session a moment after it answered the start.
      ipc.recordingStatus.mockResolvedValue(failed).mockResolvedValueOnce({
        ...IDLE_RECORDING_STATUS,
        state: "preflight",
        outputPath: "/rec/s2",
      });
      openRecording("new");
      await vi.waitFor(() => expect(result.current.status).toEqual(failed));
      await settled();
      expect(said).not.toHaveBeenCalled();
      unmount();
    });

    it("is said of the last one asked for, however late the answer to an earlier one comes", async () => {
      const gone = onItsStone();
      const { unmount } = map();
      let refuse = (_raw: unknown) => {};
      ipc.recordingStart.mockReturnValueOnce(
        new Promise((_, no) => {
          refuse = no;
        }),
      );
      openRecording("new");
      await settled();
      ipc.recordingStart.mockResolvedValue(STARTED);
      openRecording("new");
      await settled();
      refuse({ code: "internal", message: REFUSED });
      await settled();
      expect(recordingsHere.getState()).toMatchObject({ started: STARTED, refused: null });
      expect(said).not.toHaveBeenCalled();
      unmount();
      gone();
    });
  });
});

describe("Open Recording", () => {
  it("opens the room and starts nothing, though the stone stands", async () => {
    await act(() => dispatchPaletteAction("open-recording", null));
    expect(view()).toBe("recording");
    expect(ipc.recordingStart).not.toHaveBeenCalled();
  });

  it("keeps what it brings until the person lets go of where they are", () => {
    let go = () => {};
    const release = holdViewDoor((next) => {
      go = next;
    });
    const brings = vi.fn();
    try {
      primaryViewStore.setState({ view: "notes" });
      openRecording("room", brings);
      expect(brings).not.toHaveBeenCalled();
      go();
      expect(brings).toHaveBeenCalledOnce();
    } finally {
      release();
    }
  });
});
