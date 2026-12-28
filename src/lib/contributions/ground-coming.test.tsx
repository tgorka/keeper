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

it("says that it opens the view within a third of a second, and no more once the room is there", async () => {
  const view = { id: "settings", title: "Settings" } as Parameters<typeof Ground>[0]["view"];
  render(<Ground view={view} pane={<p>The settings</p>} />);
  expect(screen.queryByRole("status")).toBeNull();
  await act(() => new Promise((done) => setTimeout(done, 310)));
  expect(screen.getByRole("status")).toHaveTextContent("Opening Settings…");
  await act(async () => {
    slow.come();
    await new Promise((done) => setTimeout(done, 50));
  });
  expect(await screen.findByRole("heading", { name: "Settings" })).toBeInTheDocument();
  expect(screen.queryByText("Opening Settings…")).toBeNull();
});
