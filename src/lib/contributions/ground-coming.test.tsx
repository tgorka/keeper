/** A view that is opened says so until its room is drawn: the room's code comes with the first view (all-in-river, Story 4.5). */
import { act, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { RoomProps } from "@/components/room/room";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

const slow = vi.hoisted(() => {
  let come = () => {};
  const here = new Promise<void>((done) => {
    come = done;
  });
  return { here, come: () => come() };
});
vi.mock("@/lib/contributions/journey-shell", () => ({ DesktopJourneyView: () => null }));
vi.mock("@/components/room/room", async () => {
  await slow.here;
  const { useLayoutEffect } = await import("react");
  return {
    default: ({ title, onSize }: RoomProps) => {
      useLayoutEffect(() => {
        onSize("stone");
        return () => onSize(null);
      }, [onSize]);
      return <h1>{title}</h1>;
    },
  };
});

import { Ground } from "./ground";

afterEach(() => {
  act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
});

it("keeps a persistent live region, styles the visual pill dark/river/z-21, and clears once the room draws", async () => {
  const view = { id: "settings", title: "Settings" } as Parameters<typeof Ground>[0]["view"];
  const { container } = render(<Ground view={view} pane={<p>The settings</p>} />);
  // Persistent empty live region is mounted before 300 ms so screen readers announce the later text change.
  const live = screen.getByRole("status");
  expect(live).toBeEmptyDOMElement();
  expect(container.querySelector('[aria-hidden="true"]')).toBeNull();
  await act(() => new Promise((done) => setTimeout(done, 310)));
  expect(live).toHaveTextContent("Opening Settings…");
  const pill = container.querySelector('p[aria-hidden="true"]');
  expect(pill).toHaveTextContent("Opening Settings…");
  expect(pill).toHaveClass("dark", "room-river", "z-[21]");
  await act(async () => {
    slow.come();
    await new Promise((done) => setTimeout(done, 50));
  });
  expect(await screen.findByRole("heading", { name: "Settings" })).toBeInTheDocument();
  expect(live).toBeEmptyDOMElement();
  expect(container.querySelector('p[aria-hidden="true"]')).toBeNull();
});
