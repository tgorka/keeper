/**
 * A file named elsewhere, by a link or an agent, opened over its folder's stone (all-in-river Epic 3,
 * Story 3.1: E03-REQ-01): the steps back out of it, the same file asked for twice, another in its
 * place, and one that may not be left.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { mountedRiver } from "@/lib/links/agent-show-river";
import { nodeLink } from "@/lib/links/keeper-link";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { back, goTo, rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { LeafViewerProps } from "../leaf-viewer";
import { FEATURE_STONE, OPEN_FILE } from "../pressed";
import RiverView from "../river-view";

beforeAll(() => Promise.all([FEATURE_STONE, OPEN_FILE].map((part) => part.load())));
beforeEach(() => {
  resetRequestedPlaceForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  mayGo.mockReset().mockResolvedValue(true);
  for (const [side, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, side, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
});
afterEach(() => {
  resetRequestedPlaceForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

/** What the file answers when it is asked to go. */
const mayGo = vi.fn<() => Promise<boolean>>();

function Leaf({ node, frame }: LeafViewerProps) {
  useEffect(() => {
    frame?.viewer.say({ canLeave: () => mayGo() });
  }, [frame]);
  return <p data-testid="leaf">{node.id}</p>;
}
const leaf = () => screen.queryByTestId("leaf");

async function opened() {
  rig();
  render(
    <RiverView
      shell={{ ...shellWith(placesPort(placesFixture(0), docFixture(0))), LeafViewer: Leaf }}
    />,
  );
  await screen.findByRole("list", { name: "All drives entries" });
  goTo("Messages");
  await screen.findByRole("heading", { name: "Messages" });
}
const ask = (id: string) => {
  const onArrive = vi.fn();
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", id), { open: true, onArrive });
  });
  return onArrive;
};
const shown = async (id: string) => {
  await waitFor(() => expect(leaf()).toHaveTextContent(id));
  await settle();
};

it("leads back by its folder to where they were", async () => {
  await opened();
  const arrived = ask("f-notes-0");
  await shown("f-notes-0");
  expect(arrived).toHaveBeenCalledOnce();
  fireEvent.click(back());
  await waitFor(() => expect(leaf()).toBeNull());
  expect(await screen.findByRole("list", { name: "Notes entries" })).toBeInTheDocument();
  await settle();
  fireEvent.click(back());
  expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
});

it("stays open when it is asked for again, and is not asked to go", async () => {
  await opened();
  ask("f-notes-0");
  await shown("f-notes-0");
  const again = ask("f-notes-0");
  await waitFor(() => expect(again).toHaveBeenCalledOnce());
  await settle();
  expect(leaf()).toHaveTextContent("f-notes-0");
  expect(mayGo).not.toHaveBeenCalled();
});

it("gives way to another of its folder, with one step for each", async () => {
  await opened();
  ask("f-notes-0");
  await shown("f-notes-0");
  ask("f-notes-1");
  await shown("f-notes-1");
  fireEvent.click(back());
  await waitFor(() => expect(leaf()).toBeNull());
  await settle();
  fireEvent.click(back());
  await shown("f-notes-0");
});

it("stays when it may not be left, and what was asked for never comes", async () => {
  await opened();
  ask("f-notes-0");
  await shown("f-notes-0");
  mayGo.mockResolvedValue(false);
  const refused = ask("f-notes-1");
  await waitFor(() => expect(mayGo).toHaveBeenCalled());
  await settle();
  expect(leaf()).toHaveTextContent("f-notes-0");
  mayGo.mockResolvedValue(true);
  fireEvent.click(back());
  await waitFor(() => expect(leaf()).toBeNull());
  await settle();
  expect(leaf()).toBeNull();
  expect(refused).not.toHaveBeenCalled();
});

it("is asked before the way back from an agent's show, unless it was open before", async () => {
  await opened();
  const before = mountedRiver()?.snapshot();
  ask("f-notes-0");
  await shown("f-notes-0");
  const went = vi.fn();
  const same = mountedRiver()?.snapshot();
  await act(async () => mountedRiver()?.restore(same, went));
  await settle();
  expect(went).toHaveBeenCalledOnce();
  expect(mayGo).not.toHaveBeenCalled();
  expect(leaf()).toHaveTextContent("f-notes-0");

  mayGo.mockResolvedValue(false);
  await act(async () => mountedRiver()?.restore(before, went));
  await settle();
  expect(mayGo).toHaveBeenCalledOnce();
  expect(went).toHaveBeenCalledOnce();
  expect(leaf()).toHaveTextContent("f-notes-0");

  mayGo.mockResolvedValue(true);
  await act(async () => mountedRiver()?.restore(before, went));
  await waitFor(() => expect(leaf()).toBeNull());
  expect(went).toHaveBeenCalledTimes(2);
});

it("does not go back once something else was shown while the file thought", async () => {
  await opened();
  const before = mountedRiver()?.snapshot();
  ask("f-notes-0");
  await shown("f-notes-0");
  let answer = (_: boolean) => {};
  mayGo.mockReturnValue(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  const went = vi.fn();
  await act(async () => mountedRiver()?.restore(before, went));
  await waitFor(() => expect(mayGo).toHaveBeenCalledOnce());
  ask("f-notes-1");
  await act(async () => answer(true));
  await shown("f-notes-1");
  expect(went).not.toHaveBeenCalled();
});
