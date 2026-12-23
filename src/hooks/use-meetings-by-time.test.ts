/** When keeper has its new recordings tied by time (D-69, E10-REQ-14). */
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ASKED_AGAIN_MS, useMeetingsByTime } from "./use-meetings-by-time";

const tieByTime = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("@/lib/meetings", () => ({ tieByTime }));
const failed = vi.hoisted(() => vi.fn());
vi.mock("@/lib/failure", () => ({ logFailure: () => failed }));

beforeEach(() => {
  vi.useFakeTimers();
  tieByTime.mockReset().mockResolvedValue(undefined);
  failed.mockClear();
});
afterEach(() => vi.useRealTimers());

it("asks as keeper opens and now and then, until the app is gone", async () => {
  const { unmount } = renderHook(() => useMeetingsByTime());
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

it("does not ask again while it is still being answered", async () => {
  let answer: () => void = () => {};
  tieByTime.mockReturnValueOnce(
    new Promise((resolve) => {
      answer = () => resolve(undefined);
    }),
  );
  renderHook(() => useMeetingsByTime());
  await vi.advanceTimersByTimeAsync(3 * ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(1);
  answer();
  await vi.advanceTimersByTimeAsync(ASKED_AGAIN_MS);
  expect(tieByTime).toHaveBeenCalledTimes(2);
});
