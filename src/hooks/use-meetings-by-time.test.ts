/** When keeper has its new recordings tied by time (D-69, E10-REQ-14). */
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { ASKED_AGAIN_MS, INITIAL_ASK_DELAY_MS, useMeetingsByTime } from "./use-meetings-by-time";

const tieByTime = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("@/lib/meetings", () => ({ tieByTime }));
const failed = vi.hoisted(() => vi.fn());
vi.mock("@/lib/failure", () => ({ logFailure: () => failed }));

beforeEach(() => {
  vi.useFakeTimers();
  primaryViewStore.getState().setView("inbox");
  tieByTime.mockReset().mockResolvedValue(undefined);
  failed.mockClear();
});
afterEach(() => {
  primaryViewStore.getState().setView("inbox");
  vi.useRealTimers();
});

it("defers the first ask off cold start when not viewing recordings, then asks periodically until unmount", async () => {
  const { unmount } = renderHook(() => useMeetingsByTime());
  expect(tieByTime).toHaveBeenCalledTimes(0);

  await vi.advanceTimersByTimeAsync(INITIAL_ASK_DELAY_MS);
  expect(tieByTime).toHaveBeenCalledTimes(1);

  tieByTime.mockRejectedValueOnce(new Error("no core"));
  await vi.advanceTimersByTimeAsync(ASKED_AGAIN_MS);
  expect([tieByTime.mock.calls.length, failed.mock.calls.length]).toEqual([2, 1]);

  await vi.advanceTimersByTimeAsync(ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(3);

  unmount();
  await vi.advanceTimersByTimeAsync(ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(3);
});

it("cleans up the deferred initial timer if unmounted before it fires", async () => {
  const { unmount } = renderHook(() => useMeetingsByTime());
  unmount();
  await vi.advanceTimersByTimeAsync(INITIAL_ASK_DELAY_MS + ASKED_AGAIN_MS);
  expect(tieByTime).not.toHaveBeenCalled();
});

it("asks immediately when viewing recordings without waiting out the cold-start delay", async () => {
  primaryViewStore.getState().setView("recordings");
  renderHook(() => useMeetingsByTime());
  expect(tieByTime).toHaveBeenCalledTimes(1);

  await vi.advanceTimersByTimeAsync(INITIAL_ASK_DELAY_MS);
  expect(tieByTime).toHaveBeenCalledTimes(1);
});

it("does not ask again while it is still being answered", async () => {
  let answer: () => void = () => {};
  tieByTime.mockReturnValueOnce(
    new Promise((resolve) => {
      answer = () => resolve(undefined);
    }),
  );
  renderHook(() => useMeetingsByTime());
  await vi.advanceTimersByTimeAsync(INITIAL_ASK_DELAY_MS);
  expect(tieByTime).toHaveBeenCalledTimes(1);

  await vi.advanceTimersByTimeAsync(3 * ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(1);
  answer();
  await vi.advanceTimersByTimeAsync(ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(2);
});
