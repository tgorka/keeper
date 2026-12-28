/** The list of all places is loaded ahead of its press, once the map has drawn and the window is idle (all-in-river E04-REQ-01). */
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { drawnStore } from "@/lib/places/published";
import { typedAhead } from "@/lib/typed-ahead";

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

it("keeps what is typed after a press for the list, until it takes them", async () => {
  const key = () => {
    const event = new KeyboardEvent("keydown", { key: "p", bubbles: true, cancelable: true });
    document.body.dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(key()).toBe(false);
  const coming = desktopJourneyShell.placesList?.();
  expect(key()).toBe(true);
  await coming;
  expect(typedAhead()).toEqual(["p"]);
  expect(key()).toBe(false);

  // Nobody draws it, for the person has gone on: the keys are not kept from the map for long.
  await desktopJourneyShell.placesList?.();
  expect(key()).toBe(true);
  await later(400);
  expect(key()).toBe(false);
});

it("lets go of what was typed at once where the list does not come", async () => {
  vi.resetModules();
  vi.doMock("@/components/graph-journey/places/places-list", () => {
    throw new Error("offline");
  });
  const { desktopJourneyShell: shell } = await import("./journey-shell");
  const { typedAhead: left } = await import("@/lib/typed-ahead");
  const coming = shell.placesList?.();
  document.body.dispatchEvent(
    new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }),
  );
  await expect(coming).rejects.toThrow();
  expect(left()).toEqual([]);
  vi.doUnmock("@/components/graph-journey/places/places-list");
});

it("gives the map what puts the river out of reach from the press on that list on", () => {
  const view = document.createElement("div");
  view.innerHTML = '<div class="journey-plane"><ul><li data-place="river"></li></ul></div>';
  const stone = view.querySelector("li");
  const uncover = desktopJourneyShell.coverRiver?.(view);
  expect(stone).toHaveAttribute("inert");
  uncover?.();
  expect(stone).not.toHaveAttribute("inert");
});
