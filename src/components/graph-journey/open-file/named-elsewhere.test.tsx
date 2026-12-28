/**
 * A file named elsewhere, by a link or an agent, opened over its folder's stone (all-in-river Epic 3,
 * Story 3.1: E03-REQ-01): the steps back out of it, the same file asked for twice, another in its
 * place, and one that may not be left.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { agentShown, mountedRiver } from "@/lib/links/agent-show-river";
import { nodeLink } from "@/lib/links/keeper-link";
import {
  landOnRiverNodeNow,
  mapTurn,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { back, gate, goTo, rig, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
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

async function atRoot() {
  render(
    <RiverView
      shell={{ ...shellWith(placesPort(placesFixture(0), docFixture(0))), LeafViewer: Leaf }}
    />,
  );
  await screen.findByRole("list", { name: "All drives entries" });
}
async function opened() {
  rig();
  await atRoot();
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

it("stays over the stone they stand on, though they were on the way to another", async () => {
  const slow = gate((op, { focus }) => op === "graph.river" && focus === RIVER_IDS.notes);
  slow.rig();
  await atRoot();
  slow.shut();
  const first = ask("f-notes-0");
  await waitFor(() => expect(slow.held()).toBeGreaterThan(0));
  ask("f-readme");
  await shown("f-readme");
  await slow.open();
  await settle(200);
  expect(leaf()).toHaveTextContent("f-readme");
  expect(screen.queryByRole("list", { name: "Notes entries", hidden: true })).toBeNull();
  expect(first).not.toHaveBeenCalled();
});

it("opens after a step back that an agent's search stopped on its way", async () => {
  const slow = gate((op, { focus }) => op === "graph.river" && focus !== RIVER_IDS.notes);
  const transport = slow.rig();
  await atRoot();
  ask(RIVER_IDS.notes);
  await screen.findByRole("list", { name: "Notes entries" });
  // The drive changed: the stone behind is read anew.
  act(() => transport.emit([], true));
  await settle();
  slow.shut();
  fireEvent.click(back());
  await waitFor(() => expect(slow.held()).toBeGreaterThan(0));
  const { server, domain } = RIVER_DRIVES[0];
  const from = { server, domain, by: "mcp", bringForward: true } as const;
  act(() => agentShown.setState({ active: { ...from, seq: 1, kind: "search", query: "plan" } }));
  await settle();
  await slow.open();
  ask("f-notes-0");
  await shown("f-notes-0");
  act(() => agentShown.setState({ active: null }));
});

it("says nothing of a file that is gone to whoever may not be moved", async () => {
  await opened();
  const onMissing = vi.fn();
  const may = vi.fn(() => false);
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-nowhere"), { open: may, onMissing });
  });
  await waitFor(() => expect(may).toHaveBeenCalledOnce());
  await settle();
  expect(onMissing).not.toHaveBeenCalled();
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
  const go = vi.fn();
  const back = (snap: unknown) => act(async () => mountedRiver()?.leave(snap, go));
  await back(mountedRiver()?.snapshot());
  expect(go).toHaveBeenCalledOnce();
  expect(mayGo).not.toHaveBeenCalled();
  expect(leaf()).toHaveTextContent("f-notes-0");

  mayGo.mockResolvedValue(false);
  await back(before);
  await settle();
  expect(mayGo).toHaveBeenCalledOnce();
  expect(go).toHaveBeenCalledOnce();
  expect(leaf()).toHaveTextContent("f-notes-0");

  mayGo.mockResolvedValue(true);
  await back(before);
  await waitFor(() => expect(go).toHaveBeenCalledTimes(2));
  await waitFor(() => expect(leaf()).toBeNull());
});

it("does not lead back once something else was shown while the file thought", async () => {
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
  const go = vi.fn();
  await act(async () => mountedRiver()?.leave(before, go));
  await waitFor(() => expect(mayGo).toHaveBeenCalledOnce());
  ask("f-notes-1");
  await act(async () => answer(true));
  await shown("f-notes-1");
  expect(go).not.toHaveBeenCalled();
});

it("counts the person's own steps, so that what is looked up slowly moves nobody", async () => {
  await opened();
  const turn = mapTurn();
  goTo("Settings");
  await screen.findByRole("heading", { name: "Settings" });
  expect(mapTurn()).not.toBe(turn);
});

it("opens nothing for whoever asked, once they may not be moved", async () => {
  await opened();
  const may = vi.fn(() => false);
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-0"), { open: may });
  });
  await waitFor(() => expect(may).toHaveBeenCalled());
  await settle();
  expect(leaf()).toBeNull();
  expect(screen.getByRole("heading", { name: "Messages" })).toBeInTheDocument();

  // Asked again before the file opens: they are at its folder by then, and there it ends.
  may.mockReset().mockReturnValueOnce(true).mockReturnValue(false);
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-0"), { open: may });
  });
  await screen.findByRole("list", { name: "Notes entries" });
  await waitFor(() => expect(may).toHaveBeenCalledTimes(2));
  await settle();
  expect(leaf()).toBeNull();
});

it("leaves the file they are in alone when what was shown may not move them", async () => {
  await opened();
  ask("f-notes-0");
  await shown("f-notes-0");
  const may = vi.fn(() => false);
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: may });
  });
  await waitFor(() => expect(may).toHaveBeenCalledOnce());
  await settle();
  expect(mayGo).not.toHaveBeenCalled();
  expect(leaf()).toHaveTextContent("f-notes-0");

  // Nor is it closed for nothing where they begin to write in it while it is asked.
  may.mockReset().mockReturnValueOnce(true).mockReturnValue(false);
  act(() => {
    landOnRiverNodeNow(nodeLink("tgdrive", "f-notes-1"), { open: may });
  });
  await waitFor(() => expect(may).toHaveBeenCalledTimes(2));
  await settle();
  expect(mayGo).toHaveBeenCalledOnce();
  expect(leaf()).toHaveTextContent("f-notes-0");
});
