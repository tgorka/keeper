/**
 * An open file among the ways back (D-112, D-114, D-115): a pinned one closes to its row in Pins, the lists
 * under the arrows call it by its name and ask before it goes, and the history has it once.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { walked } from "@/lib/places/history";
import { back, forward, NO_PINS, rig, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { LeafViewerProps } from "../leaf-viewer";
import type { HistoryChange, HistoryDoc, Pin } from "../places/contract";
import { VISIT_LIST } from "../places/ways-back";
import { FEATURE_STONE, OPEN_FILE, RIVER_MENU, WAYS_BACK } from "../pressed";
import RiverView from "../river-view";

beforeAll(() =>
  Promise.all(
    [RIVER_MENU, VISIT_LIST, FEATURE_STONE, WAYS_BACK, OPEN_FILE].map((part) => part.load()),
  ),
);
beforeEach(() => {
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
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const LINK = nodeLink("tgdrive", RIVER_IDS.harborWalk);
const WALK: Pin = { kind: "node", link: LINK, title: "Harbor walk", folder: false };
/** What the file answers when it is asked to go. */
let mayGo: () => Promise<boolean> = async () => true;

function Leaf({ node, frame }: LeafViewerProps) {
  useEffect(() => {
    frame?.viewer.say({ canLeave: () => mayGo() });
  }, [frame]);
  return <p data-testid="leaf">{node.title}</p>;
}

function kept() {
  let doc: HistoryDoc = { off: false, visits: [] };
  const heard = new Set<() => void>();
  return {
    titles: () => doc.visits.map(({ title }) => title),
    port: {
      doc: {
        get: () => doc,
        subscribe: (changed: () => void) => {
          heard.add(changed);
          return () => heard.delete(changed);
        },
      },
      change: async (change: HistoryChange) => {
        doc = walked(doc, change);
        for (const one of heard) one();
      },
    },
  };
}

const leaf = () => screen.queryByTestId("leaf");
const pinRow = () =>
  document.querySelector<HTMLElement>(`[data-place-row="pin:node:${LINK}"]`) as HTMLElement;

async function opened() {
  mayGo = async () => true;
  rig();
  const history = kept();
  const port = {
    ...placesPort(placesFixture(0), { ...NO_PINS, more: [WALK] }),
    history: history.port,
  };
  render(<RiverView shell={{ ...shellWith(port), LeafViewer: Leaf }} />);
  await screen.findByRole("list", { name: "All drives entries" });
  fireEvent.click(screen.getByRole("button", { name: "Options" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Pins" }));
  await waitFor(() => expect(pinRow()).not.toBeNull());
  await settle(150);
  fireEvent.click(pinRow());
  await waitFor(() => expect(leaf()).toHaveTextContent("Harbor walk"));
  await settle();
  return history;
}
const entries = async (way: "Places behind" | "Places ahead") => {
  fireEvent.click(screen.getByRole("button", { name: way }));
  const menu = await screen.findByRole("menu");
  return within(menu).getAllByRole("menuitem");
};

it("closes a pinned file to its row in Pins, by Escape and by Back", async () => {
  await opened();
  const parent = document.querySelector('[data-place="parent"] button') as HTMLElement;
  fireEvent.keyDown(parent, { key: "Escape" });
  await waitFor(() => expect(leaf()).toBeNull());
  expect(screen.getByRole("heading", { name: "Pins" })).toBeInTheDocument();
  await waitFor(() => expect(pinRow()).toHaveFocus());

  fireEvent.click(forward());
  await waitFor(() => expect(leaf()).not.toBeNull());
  fireEvent.click(back());
  await waitFor(() => expect(leaf()).toBeNull());
  expect(pinRow()).toBeInTheDocument();
});

it("is in the lists by its own name, and asked before a choice leaves it", async () => {
  await opened();
  let answer: (may: boolean) => void = () => {};
  const asked = vi.fn(() => new Promise<boolean>((done) => (answer = done)));
  mayGo = asked;
  const drives = (await entries("Places behind")).find((one) =>
    one.textContent?.startsWith("All drives"),
  );
  fireEvent.click(drives as HTMLElement);
  await waitFor(() => expect(asked).toHaveBeenCalledTimes(1));
  await settle();
  expect(leaf()).not.toBeNull();

  await act(async () => answer(true));
  await screen.findByRole("list", { name: "All drives entries" });
  expect(leaf()).toBeNull();
  const ahead = (await entries("Places ahead")).map((one) => one.textContent);
  expect(ahead.slice(0, 2)).toEqual(["Pins, Feature", expect.stringMatching(/^Harbor walk, File/)]);
});

it("is one visit of the history, and closing it is none", async () => {
  const history = await opened();
  await waitFor(() => expect(history.titles()).toEqual(["Harbor walk", "Pins"]));
  fireEvent.click(back());
  await waitFor(() => expect(leaf()).toBeNull());
  await settle(100);
  expect(history.titles()).toEqual(["Harbor walk", "Pins"]);
});
