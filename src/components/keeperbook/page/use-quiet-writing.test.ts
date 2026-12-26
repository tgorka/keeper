import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { isQuiet } from "@/lib/quiet";
import { useQuietWriting, WRITTEN_MS } from "./use-quiet-writing";

let page: HTMLElement;
const says = (type: string, on: Element, pointerType = "pen") => {
  const event = new MouseEvent(type, { bubbles: true });
  const facts = { pointerType, pointerId: 7, relatedTarget: null };
  for (const [key, value] of Object.entries(facts)) Object.defineProperty(event, key, { value });
  on.dispatchEvent(event);
};
const pass = (ms: number) => vi.advanceTimersByTime(ms);
/** So long the pen itself counts as near after it left. */
const HAND_MS = 351;

beforeEach(() => {
  vi.useFakeTimers();
  page = document.body.appendChild(document.createElement("div"));
});
afterEach(() => {
  page.remove();
  vi.useRealTimers();
});

it("is quiet from the pen's first hover over the page until somebody has stopped writing", () => {
  const { unmount } = renderHook(() => useQuietWriting(page, true));
  expect(isQuiet()).toBe(false);
  says("pointermove", page);
  expect(isQuiet()).toBe(true);
  says("pointerout", page);
  pass(HAND_MS + WRITTEN_MS - 100);
  // The next word.
  says("pointermove", page);
  says("pointerout", page);
  pass(HAND_MS + WRITTEN_MS - 100);
  expect(isQuiet()).toBe(true);
  pass(200);
  expect(isQuiet()).toBe(false);
  says("pointermove", page);
  unmount();
  expect(isQuiet()).toBe(false);
});

it("is not for a pen elsewhere, a finger, a mouse, or a page that is only read", () => {
  const { rerender, unmount } = renderHook(({ writable }) => useQuietWriting(page, writable), {
    initialProps: { writable: true },
  });
  says("pointermove", document.body);
  says("pointerdown", page, "touch");
  says("pointermove", page, "mouse");
  expect(isQuiet()).toBe(false);
  says("pointermove", page);
  rerender({ writable: false });
  expect(isQuiet()).toBe(false);
  says("pointermove", page);
  expect(isQuiet()).toBe(false);
  unmount();
});
