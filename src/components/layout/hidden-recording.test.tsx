/**
 * A recording running when the Recording view becomes hidden stays on screen,
 * with Stop, wherever the person is (makidrive home, E01-REQ-04).
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";

const recordingStatus = vi.hoisted(() => vi.fn());
const recordingStop = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  recordingStatus,
  recordingStop,
}));

import { AppShell } from "@/components/layout/app-shell";
import { HIDDEN_RECORDING_POLL_MS } from "@/components/layout/recording-pane";
import { BANNER_STOP_LABEL } from "@/components/recording/active-recording-banner";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";

const LIVE = { ...IDLE_RECORDING_STATUS, state: "recording", startedAtEpochMs: Date.now() };
const hideRecording = () =>
  act(async () =>
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["recording", "recordings"] })),
  );

beforeEach(() => {
  recordingStatus.mockReset().mockResolvedValue(LIVE);
  recordingStop.mockClear();
  capabilitiesStore
    .getState()
    .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, recording: true });
  primaryViewStore.setState({ view: "settings" });
});

it("draws the running recording's Stop once its view is hidden, and stops it", async () => {
  render(<AppShell />);
  expect(screen.queryByRole("button", { name: BANNER_STOP_LABEL })).toBeNull();
  await hideRecording();
  fireEvent.click(await screen.findByRole("button", { name: BANNER_STOP_LABEL }));
  expect(recordingStop).toHaveBeenCalledTimes(1);
});

it("draws a recording that went live after its view was hidden", async () => {
  vi.useFakeTimers();
  try {
    recordingStatus.mockResolvedValue(IDLE_RECORDING_STATUS);
    render(<AppShell />);
    await hideRecording();
    recordingStatus.mockResolvedValue(LIVE);
    expect(screen.queryByRole("button", { name: BANNER_STOP_LABEL })).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(HIDDEN_RECORDING_POLL_MS));
    expect(screen.getByRole("button", { name: BANNER_STOP_LABEL })).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});

it("draws nothing when no recording runs", async () => {
  recordingStatus.mockResolvedValue(IDLE_RECORDING_STATUS);
  render(<AppShell />);
  await hideRecording();
  await waitFor(() => expect(recordingStatus).toHaveBeenCalled());
  expect(screen.queryByRole("button", { name: BANNER_STOP_LABEL })).toBeNull();
});
