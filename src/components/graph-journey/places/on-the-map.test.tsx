/**
 * Places on the real map (epic-journey-places, story 8): flags, features' own stones, Back and
 * Forward, pins, kept searches and relationships, over the fixture's three drives and a port that
 * keeps its document in memory.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../../dev/river-transport";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";
import type { PlacesDoc, PlaceVm } from "./contract";

const NOTES = nodeLink("tgdrive", RIVER_IDS.notes);

function rig(options: RiverTransportOptions = {}) {
  const transport = riverTransport({
    domains: RIVER_DRIVES,
    ...options,
    answer: (operation, input) => {
      const own = options.answer?.(operation, input);
      if (own !== undefined || operation !== "link.resolve") return own;
      const [, domain, node] =
        /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec((input as { link: string }).link) ?? [];
      return { kind: "node", server: RIVER_DRIVES[0].server, domain, node };
    },
  });
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const NO_PINS: PlacesDoc = { pins: [null, null, null, null, null], searches: [], seen: {} };

function shellWith(port: ReturnType<typeof placesPort> | undefined): JourneyShell {
  return {
    openWindow: vi.fn(async () => "opened"),
    LeafViewer: () => null,
    places: port,
  };
}

async function opened({
  places = placesFixture(0),
  doc = docFixture(0) as PlacesDoc | null,
  port = placesPort(places, doc) as ReturnType<typeof placesPort> | undefined,
} = {}) {
  const view = render(<RiverView shell={shellWith(port)} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return { port: port as ReturnType<typeof placesPort>, view };
}

const river = () => document.querySelector<HTMLElement>('[data-place="river"]') as HTMLElement;
const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((item) => item.textContent);
const flags = () => screen.getByRole("group", { name: "Pinned places" });
const goTo = (name: string) =>
  fireEvent.click(within(flags()).getByRole("button", { name: new RegExp(`^Go to ${name}`) }));
const back = () => screen.getByRole("button", { name: /^Back/ });
const forward = () => screen.getByRole("button", { name: /^Forward/ });
const enter = async (name: string) => {
  const stone = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
    (el) => el.querySelector(".journey-title-text")?.textContent === name,
  );
  fireEvent.click(stone?.querySelector("[data-stone-button]") as HTMLElement);
  await screen.findByRole("list", { name: `${name} entries` });
};

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a flag on the bank (E06-REQ-01, 02)", () => {
  it("stands whatever is in the river, and leads to its place; Back returns", async () => {
    rig();
    await opened();
    expect(back()).toBeDisabled();
    await enter("Notes");
    goTo("Messages");
    expect(await screen.findByRole("heading", { name: "Messages" })).toHaveFocus();
    expect(crumbs()).toEqual(["All drives", "Messages"]);
    expect(within(flags()).getAllByRole("button", { name: /^Go to/ })).toHaveLength(5);
    // The stone they came from waits on the left bank.
    expect(document.querySelector('[data-place="parent"]')).toHaveTextContent(/Back to.*Notes/i);
    expect(back()).toHaveAttribute("title", "Back to Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(forward()).toHaveAttribute("title", "Forward to Messages");
    // The river is where they are: nothing fell to the page.
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("opens on what is new alone from a reading that counts it", async () => {
    rig();
    await opened();
    fireEvent.click(within(flags()).getByRole("button", { name: /3 unread/ }));
    await screen.findByRole("heading", { name: "Messages" });
    expect(within(river()).queryByText("Ferry office")).toBeNull();
    fireEvent.click(within(river()).getByRole("radio", { name: /^All/ }));
    expect(within(river()).getByText("Ferry office")).toBeInTheDocument();
  });

  it("does its act where the person is, and that is no visit (E06-REQ-07)", async () => {
    rig();
    const places = placesFixture(0);
    const pause = vi.fn(() => null);
    const act_ = places[0].reading.act;
    if (act_ === undefined) throw new Error("no act");
    places[0] = { ...places[0], reading: { ...places[0].reading, act: { ...act_, run: pause } } };
    await opened({ places });
    await enter("Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    fireEvent.click(within(flags()).getByRole("button", { name: /Pause recording/ }));
    expect(pause).toHaveBeenCalledOnce();
    expect(crumbs()).toEqual(["All drives"]);
    expect(forward()).toHaveAttribute("title", "Forward to Notes");
  });

  it("has nothing to stand on the web, where Back and Forward still work", async () => {
    rig();
    render(<RiverView />);
    await screen.findByRole("list", { name: "All drives entries" });
    expect(screen.queryByRole("group", { name: "Pinned places" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Pin / })).toBeNull();
    await enter("Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });
});

describe("a feature on its folder's stone (E06-REQ-10)", () => {
  const inNotes = (): PlaceVm[] =>
    placesFixture(0).map((place) =>
      place.id === "recordings" ? { ...place, folders: [NOTES] } : place,
    );

  it("leads to the folder, where it says and does the same above the list", async () => {
    rig();
    await opened({ places: inNotes() });
    await act(async () => {});
    goTo("Recordings");
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(within(river()).getByText("Harbor call, into tgdrive")).toBeInTheDocument();
    expect(within(river()).getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
    // The whole feature is one press away, and Back returns to the folder.
    fireEvent.click(within(river()).getByRole("button", { name: /All of Recordings/ }));
    await screen.findByRole("heading", { name: "Recordings" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
  });
});

describe("Back and Forward (E06-REQ-06)", () => {
  it("brings the filter, the row and its mark back", async () => {
    rig();
    await opened();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    const results = await screen.findByRole("list", { name: "Notes filter results" });
    fireEvent.click(await within(results).findByRole("link", { name: /^Journal/ }));
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes", "Journal"]));
    fireEvent.keyDown(river(), { key: "ArrowLeft", code: "ArrowLeft", altKey: true });
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes"]));
    expect(await screen.findByRole("textbox", { name: "Filter Notes" })).toHaveValue("jour");
    const again = await screen.findByRole("list", { name: "Notes filter results" });
    const row = await within(again).findByRole("link", { name: /^Journal/ });
    expect(row.closest(".journey-face-row")).toHaveClass("journey-face-returned");
  });

  it("steps through a place, an answer and a file, and forgets what was ahead on a new way", async () => {
    rig();
    await opened();
    goTo("Notifications");
    await screen.findByRole("heading", { name: "Notifications" });
    goTo("harbor");
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    fireEvent.click(back());
    expect(await screen.findByRole("heading", { name: "Notifications" })).toBeInTheDocument();
    fireEvent.click(forward());
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    fireEvent.click(back());
    await screen.findByRole("heading", { name: "Notifications" });
    goTo("Settings");
    await screen.findByRole("heading", { name: "Settings" });
    expect(forward()).toBeDisabled();
  });

  it("passes over a stone that is gone, and says so", async () => {
    let gone = false;
    rig({
      answer: (operation, input) => {
        const { focus, node } = input as { focus?: string; node?: string };
        if (gone && operation === "graph.river" && focus === RIVER_IDS.notes) {
          throw { code: "NOT_FOUND", reason: "unknown_node", message: "gone", retryable: false };
        }
        void node;
        return undefined;
      },
    });
    await opened();
    await enter("Notes");
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("heading", { name: "Notifications" });
    fireEvent.click(screen.getByRole("button", { name: "All drives" }));
    await screen.findByRole("list", { name: "All drives entries" });
    gone = true;
    fireEvent.click(back());
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("is gone."));
    await waitFor(() => expect(back()).toBeDisabled());
  });

  it("goes on where the map was left when another view of keeper took its place", async () => {
    rig();
    const { view, port } = await opened();
    await enter("Notes");
    view.unmount();
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });
});

describe("pinning (E06-REQ-03, 04)", () => {
  it("pins what stands in the river, and P takes it down where it stood", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    await enter("Notes");
    fireEvent.click(within(river()).getByRole("button", { name: /^Pin Notes/ }));
    await waitFor(() => expect(port.changes).toHaveLength(1));
    expect(port.changes[0]).toEqual({
      kind: "pin",
      slot: 0,
      pin: { kind: "node", link: NOTES, title: "Notes", folder: true },
    });
    expect(await within(flags()).findByText(/^\d+ items$/)).toBeInTheDocument();
    fireEvent.keyDown(river(), { key: "p", code: "KeyP" });
    await waitFor(() => expect(port.changes.slice(-1)[0]).toEqual({ kind: "unpin", slot: 0 }));
  });

  it("asks which flag gives its place when all five are up", async () => {
    rig();
    const { port } = await opened();
    await enter("Notes");
    fireEvent.click(within(river()).getByRole("button", { name: /^Pin Notes/ }));
    fireEvent.click(within(river()).getByRole("button", { name: /Settings/ }));
    await waitFor(() =>
      expect(port.changes).toEqual([
        { kind: "pin", slot: 2, pin: expect.objectContaining({ kind: "node", title: "Notes" }) },
      ]),
    );
    // The others stand where they did.
    expect(within(flags()).getAllByRole("button", { name: /^Go to/ })).toHaveLength(5);
  });

  it("asks it of a kept search on its own stone, and of no stone they go on to", async () => {
    rig();
    await opened({
      doc: {
        ...docFixture(0),
        pins: [...docFixture(0).pins.slice(0, 4), { kind: "place", id: "sync" }],
      },
    });
    goTo("Sync");
    await screen.findByRole("heading", { name: "Sync" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    fireEvent.click(await screen.findByRole("button", { name: /^Pin harbor/ }));
    expect(await screen.findByRole("button", { name: "Replace Sync" })).toBeInTheDocument();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    expect(screen.queryByRole("button", { name: /^Replace/ })).toBeNull();
  });

  it("says a pinned folder is not here when it is gone, and keeps its flag", async () => {
    rig({
      answer: (operation, input) => {
        if (operation === "graph.river" && (input as { focus?: string }).focus === "n-lost") {
          throw { code: "NOT_FOUND", reason: "unknown_node", message: "gone", retryable: false };
        }
        return undefined;
      },
    });
    const lost = nodeLink("tgdrive", "n-lost");
    await opened({
      doc: {
        ...NO_PINS,
        pins: [{ kind: "node", link: lost, title: "Lost", folder: true }, null, null, null, null],
      },
    });
    expect(await within(flags()).findByText("Not here now")).toBeInTheDocument();
  });
});

describe("a kept search (E06-REQ-30, 31)", () => {
  it("keeps the answer that stands under a name, then pins it", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    fireEvent.keyDown(river(), { key: "k", code: "KeyK", ctrlKey: true });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Keep this search" }));
    fireEvent.submit(
      (await within(river()).findByRole("textbox")).closest("form") as HTMLFormElement,
    );
    await waitFor(() => expect(port.changes[0]?.kind).toBe("keepSearch"));
    const [kept] = port.changes;
    if (kept.kind !== "keepSearch") throw new Error("not kept");
    expect(kept.search).toMatchObject({ name: "harbor", question: { text: "harbor" } });
    expect(kept.search.known?.length).toBeGreaterThan(0);
    fireEvent.click(await within(river()).findByRole("button", { name: /^Pin harbor/ }));
    await waitFor(() =>
      expect(port.changes.slice(-1)[0]).toEqual({
        kind: "pin",
        slot: 0,
        pin: { kind: "search", id: kept.search.id },
      }),
    );
  });
});

describe("what is really related (E06-REQ-13, 32)", () => {
  it("draws a named edge from a flag to what it is about, and none for being pinned", async () => {
    rig();
    const places = placesFixture(0).map((place) =>
      place.id === "recordings"
        ? { ...place, ties: [{ link: NOTES, verb: "Records into" }] }
        : place,
    );
    await opened({ places });
    const tied = () => screen.queryAllByRole("button", { name: "Recordings records into Notes" });
    // At the root it is about a row, in the folder about the stone, elsewhere about nothing.
    await waitFor(() => expect(tied()).toHaveLength(1));
    await enter("Notes");
    expect(tied()).toHaveLength(1);
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    await enter("Session records");
    expect(tied()).toHaveLength(0);
    expect(document.querySelectorAll('[data-edge^="tie:"]')).toHaveLength(0);
  });

  it("says what an edge is without moving the map, and asks a question from it", async () => {
    rig();
    await opened();
    const name = await screen.findByRole("button", { name: "All drives contains Notes" });
    fireEvent.click(name);
    const note = await screen.findByRole("dialog");
    expect(note).toHaveTextContent(/contains/);
    expect(crumbs()).toEqual(["All drives"]);
    fireEvent.keyDown(note, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(name).toHaveFocus();
  });
});

it("has no moderate, serious or critical accessibility violation on a feature's stone", async () => {
  rig();
  await opened();
  goTo("Notifications");
  await screen.findByRole("heading", { name: "Notifications" });
  const { violations } = await axe.run(document.body, {
    rules: { "color-contrast": { enabled: false }, region: { enabled: false } },
  });
  expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html.slice(0, 120)])).toEqual([]);
});
