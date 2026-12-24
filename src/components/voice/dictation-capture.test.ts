import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { startDictationCapture } from "./dictation-capture";
import { bytesToBase64 } from "./dictation-sound";

const ipc = vi.hoisted(() => ({
  dictationStart: vi.fn(async () => 7),
  dictationStop: vi.fn(async () => new Uint8Array([1, 2, 3, 4]).buffer),
  dictationCancel: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/client", () => ipc);

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
});
afterEach(() => vi.useRealTimers());

it("counts the seconds, says once that the minute is over, and gives the sound", async () => {
  const seconds: number[] = [];
  const onLimit = vi.fn();
  const session = await startDictationCapture({
    onElapsedSeconds: (one) => seconds.push(one),
    onLimit,
  });
  vi.advanceTimersByTime(4_100);
  expect(seconds[seconds.length - 1]).toBe(4);
  expect(onLimit).not.toHaveBeenCalled();
  vi.advanceTimersByTime(70_000);
  expect(seconds[seconds.length - 1]).toBe(60);
  expect(onLimit).toHaveBeenCalledOnce();
  expect(await session.stop()).toEqual(new Uint8Array([1, 2, 3, 4]));
  expect(ipc.dictationStop).toHaveBeenCalledWith(7);
});

it("lets the microphone go on cancel and stops counting", async () => {
  const onLimit = vi.fn();
  const session = await startDictationCapture({ onLimit });
  session.cancel();
  vi.advanceTimersByTime(70_000);
  expect(ipc.dictationCancel).toHaveBeenCalledExactlyOnceWith(7);
  expect(onLimit).not.toHaveBeenCalled();
});

it("encodes a whole minute", () => {
  const minute = new Uint8Array(1_920_000).map((_, i) => i % 251);
  expect(bytesToBase64(minute)).toBe(Buffer.from(minute).toString("base64"));
});
