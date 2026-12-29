/** The click of a pointer that the hand made `agoMs` ago and a busy page hears only now. */
import { createEvent, fireEvent } from "@testing-library/react";

export function lateClick(on: Element, agoMs: number, detail = 2): void {
  const click = createEvent.click(on, { detail });
  // jsdom has the time of day there, where a browser has the page's own clock.
  Object.defineProperty(click, "timeStamp", { value: Math.max(1, performance.now() - agoMs) });
  fireEvent(on, click);
}
