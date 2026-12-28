/** The list of all places is loaded ahead of its press, once the map has drawn and the window is idle (all-in-river E04-REQ-01). */
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { drawnStore } from "@/lib/places/published";

const asked = vi.hoisted(() => vi.fn());
vi.mock("@/components/graph-journey/places/places-list", () => {
  asked();
  return { PlacesList: () => null };
});
vi.mock("./needs-line", () => ({ default: () => null, RoomEnd: () => null }));

import { desktopJourneyShell } from "./journey-shell";

beforeEach(() => {
  vi.useFakeTimers();
  drawnStore.setState({ drawn: false });
});
afterEach(() => {
  drawnStore.setState({ drawn: false });
  vi.useRealTimers();
});

const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

it("waits for the map and then for a quiet moment, and asks for nothing once the map has gone", async () => {
  const Line = desktopJourneyShell.Line as NonNullable<typeof desktopJourneyShell.Line>;
  const gone = render(<Line />);
  await later(10_000);
  expect(asked).not.toHaveBeenCalled();
  act(() => drawnStore.setState({ drawn: true }));
  gone.unmount();
  await later(10_000);
  expect(asked).not.toHaveBeenCalled();

  render(<Line />);
  await later(100);
  expect(asked).not.toHaveBeenCalled();
  await later(10_000);
  await vi.waitFor(() => expect(asked).toHaveBeenCalledOnce());
});
