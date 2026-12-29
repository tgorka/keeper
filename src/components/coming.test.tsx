/** What is on its way says so after a moment, and what did not come offers to ask again (all-in-river, Story 4.5). */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { COMING_MS, Coming, NotRead } from "./coming";

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

it("is silent for a moment, and then says what is on its way", () => {
  const { container, rerender } = render(<Coming what="Voice" />);
  act(() => vi.advanceTimersByTime(COMING_MS - 1));
  expect(container).toBeEmptyDOMElement();
  act(() => vi.advanceTimersByTime(1));
  expect(screen.getByRole("status")).toHaveTextContent("Reading Voice…");
  rerender(<Coming does="Opening" what="Settings" />);
  expect(screen.getByRole("status")).toHaveTextContent("Opening Settings…");
  // The person is told before a third of a second is over.
  expect(COMING_MS).toBeLessThanOrEqual(300);
});

it("says what could not be read, and asks again", () => {
  const again = vi.fn();
  render(<NotRead what="Voice" onAgain={again} />);
  expect(screen.getByRole("alert")).toHaveTextContent("Voice could not be read.");
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(again).toHaveBeenCalledOnce();
});
