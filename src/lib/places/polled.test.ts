/** What the map asks by itself, and when it holds its question back. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { keepQuiet } from "@/lib/quiet";
import { publishedStore, publishPlace } from "./published";
import { polled } from "./signals";

const EVERY = 5_000;
const none = () => {};
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
let stops: (() => void)[] = [];
let letGo = none;
const asks = (first = false, waits = true) => {
  const ask = vi.fn(async () => {});
  stops.push(polled(null, EVERY, ask, none, first, waits));
  return ask;
};

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  letGo();
  for (const stop of stops) stop();
  stops = [];
  window.dispatchEvent(new Event("focus"));
  vi.useRealTimers();
});

it("leaves its turns out while it is quiet, and makes up for them once, soon after", async () => {
  const ask = asks();
  await pass(EVERY);
  expect(ask).toHaveBeenCalledTimes(2);
  letGo = keepQuiet();
  await pass(EVERY * 4);
  expect(ask).toHaveBeenCalledTimes(2);
  letGo();
  await pass(2_000);
  expect(ask).toHaveBeenCalledTimes(3);
});

it("makes up for nothing where no turn was left out", async () => {
  const ask = asks();
  await pass(1_000);
  keepQuiet()();
  await pass(3_000);
  expect(ask).toHaveBeenCalledTimes(1);
});

it("asks once a minute all the same, for whoever writes for an hour", async () => {
  const ask = asks();
  letGo = keepQuiet();
  await pass(10 * 60_000);
  expect(ask.mock.calls.length).toBeGreaterThanOrEqual(10);
  expect(ask.mock.calls.length).toBeLessThanOrEqual(12);
});

it("does not have everybody ask in one moment when it is over", async () => {
  const all = Array.from({ length: 8 }, () => asks());
  letGo = keepQuiet();
  await pass(EVERY);
  for (const ask of all) ask.mockClear();
  letGo();
  let most = 0;
  for (let at = 0; at < 2_000; at += 50) {
    const before = all.map((ask) => ask.mock.calls.length);
    await pass(50);
    most = Math.max(most, all.filter((ask, i) => ask.mock.calls.length > before[i]).length);
  }
  expect(most).toBe(1);
  expect(all.map((ask) => ask.mock.calls.length)).toEqual(all.map(() => 1));
});

it("holds nothing back of what somebody has to be told at once", async () => {
  letGo = keepQuiet();
  const ask = asks(false, false);
  await pass(EVERY * 2);
  expect(ask).toHaveBeenCalledTimes(3);
});

it("asks nothing after it was left, though a turn of it was still to come", async () => {
  const ask = asks();
  letGo = keepQuiet();
  await pass(EVERY);
  letGo();
  for (const stop of stops) stop();
  await pass(10_000);
  expect(ask).toHaveBeenCalledTimes(1);
});

it("throttles background polls while the window is blurred and catches up on focus", async () => {
  const ask = asks();
  await pass(EVERY);
  expect(ask).toHaveBeenCalledTimes(2);
  window.dispatchEvent(new Event("blur"));
  await pass(EVERY * 4);
  expect(ask).toHaveBeenCalledTimes(2);
  window.dispatchEvent(new Event("focus"));
  await pass(2_000);
  expect(ask).toHaveBeenCalledTimes(3);
});

it("starts throttled when mounted while the window is already blurred", async () => {
  window.dispatchEvent(new Event("blur"));
  const ask = asks();
  expect(ask).toHaveBeenCalledTimes(1);
  await pass(EVERY * 4);
  expect(ask).toHaveBeenCalledTimes(1);
  window.dispatchEvent(new Event("focus"));
  await pass(2_000);
  expect(ask).toHaveBeenCalledTimes(2);
});

it("publishPlace skips store updates when publishing the same vm reference or removing an absent id", () => {
  const vm = {
    id: "companion",
    title: "Companion",
  } as unknown as PlaceVm;
  const listener = vi.fn();
  const unsub = publishedStore.subscribe(listener);
  publishPlace("companion", null);
  expect(listener).not.toHaveBeenCalled();
  publishPlace("companion", vm);
  expect(listener).toHaveBeenCalledTimes(1);
  publishPlace("companion", vm);
  expect(listener).toHaveBeenCalledTimes(1);
  publishPlace("companion", null);
  expect(listener).toHaveBeenCalledTimes(2);
  publishPlace("companion", null);
  expect(listener).toHaveBeenCalledTimes(2);
  unsub();
});
