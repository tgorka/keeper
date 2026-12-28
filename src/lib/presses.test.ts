/** What is held, and since when (`presses.ts`). */
import { fireEvent } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { followPresses, heldSince } from "./presses";

let stop = () => {};
beforeEach(() => {
  vi.useFakeTimers();
  stop = followPresses();
});
afterEach(() => {
  stop();
  document.body.replaceChildren();
  vi.useRealTimers();
});

it("knows a key that is held on while the focus goes from one thing to another", () => {
  const [from, to] = [document.createElement("button"), document.createElement("button")];
  document.body.append(from, to);
  from.focus();
  fireEvent.keyDown(from, { key: "Enter" });
  vi.advanceTimersByTime(50);
  to.focus();
  expect(heldSince(Date.now())).toBe(true);
  // Pressed anew it is no old press.
  const before = Date.now() - 1;
  fireEvent.keyUp(to, { key: "Enter" });
  fireEvent.keyDown(to, { key: "Enter" });
  expect(heldSince(before)).toBe(false);
});

it("knows that Space was let go also where a Mac's Option made another space of it", () => {
  fireEvent.keyDown(document.body, { key: " ", code: "Space" });
  expect(heldSince(Date.now())).toBe(true);
  fireEvent.keyDown(document.body, { key: "Alt", code: "AltLeft", altKey: true });
  fireEvent.keyUp(document.body, { key: "\u00a0", code: "Space", altKey: true });
  vi.advanceTimersByTime(5_000);
  expect(heldSince(Date.now())).toBe(false);
});

it("forgets what was held once the window itself is left", () => {
  fireEvent.keyDown(document.body, { key: "Enter" });
  expect(heldSince(Date.now())).toBe(true);
  fireEvent.blur(window);
  expect(heldSince(Date.now())).toBe(false);
});
