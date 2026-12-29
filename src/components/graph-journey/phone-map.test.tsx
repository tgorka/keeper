/**
 * The map of a phone and a tablet (D-116): read alone, and asked no Cypher. A query that was kept on a
 * computer comes here with its pins and its command, so each way to it says why there is no answer.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { phoneJourneyShell } from "@/lib/contributions/journey-shell";
import { resetCoreClientForTest } from "@/lib/core";
import { applied } from "@/lib/places/kept";
import {
  answer,
  crumbs,
  enter,
  goTo as goToFlag,
  NO_PINS,
  opened,
  rig,
  settle,
} from "@/test/river-map-rig";
import { placesFixture } from "../../../dev/river-places-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { byQuery } from "./atlas";
import type { PlacesDoc } from "./places/contract";
import { newSearch } from "./places/kept-search-stone";
import { RIVER_MENU } from "./pressed";
import { NO_QUESTION } from "./search-question";
import type { JourneyShell, MapCornerProps } from "./shell-port";

// The shell a phone gets, but for what its places come from: the rig has its own.
const { places: _, LeafViewer: __, ...PHONE } = phoneJourneyShell;
const SAID = "A Cypher query does not work on this device.";
const query = newSearch(
  { ...NO_QUESTION, how: "cypher", text: "MATCH (n:Collection) RETURN n" },
  "Folders",
);
const words = newSearch({ ...NO_QUESTION, text: "harbor" }, "Harbor");
const DOC = applied(
  {
    ...NO_PINS,
    searches: [query, words],
    pins: [
      { kind: "place", id: "searches" },
      null,
      null,
      { kind: "search", id: words.id },
      { kind: "search", id: query.id },
    ],
  },
  { kind: "see", notices: [], atMs: 0 },
) as PlacesDoc;

const ASKS_QUERIES = ["graph.cypher", "graph.vocabulary"];

async function phone(shell: Partial<JourneyShell> = PHONE) {
  const transport = rig();
  await opened({ doc: DOC, shell });
  await settle();
  const asked = (...operations: string[]) =>
    transport.calls.filter(({ operation }) => operations.includes(operation));
  return { asked, queries: () => asked(...ASKS_QUERIES) };
}

const flag = (slot: number) =>
  document.querySelector<HTMLElement>(`.place-flag[data-slot="${slot}"]`) as HTMLElement;
const goTo = (slot: number) =>
  fireEvent.click(within(flag(slot)).getByRole("button", { name: /^Go to / }));
const bar = () => document.querySelector<HTMLInputElement>(".journey-search-input") as HTMLElement;
const unfold = () => {
  fireEvent.click(bar());
  act(() => bar().focus());
};
const write = async (text: string) => {
  unfold();
  fireEvent.change(bar(), { target: { value: text } });
  await settle();
};
const command = async (text: string) => {
  await write(text);
  await waitFor(() => expect(document.querySelector("[data-command-menu]")).not.toBeNull());
};
const refused = async () => {
  await waitFor(() => expect(answer()).toHaveTextContent(SAID));
};

beforeAll(async () => {
  await Promise.all([RIVER_MENU.load(), byQuery()]);
});
beforeEach(() => growSearch());
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

describe("a kept query where none is answered", () => {
  it("is never asked by itself, and its flag says so; kept words are read as anywhere", async () => {
    const { queries } = await phone();
    await waitFor(() => expect(flag(3)).toHaveTextContent(/result|new/));
    expect(flag(4)).toHaveTextContent("Not on this device");
    expect(queries()).toEqual([]);
  });

  it("is asked where queries are answered", async () => {
    const { asked } = await phone({ ...PHONE, queries: true });
    await waitFor(() => expect(asked("graph.cypher").length).toBeGreaterThan(0));
    expect(flag(4)).not.toHaveTextContent("Not on this device");
  });

  it("says it from its flag", async () => {
    const { queries } = await phone();
    goTo(4);
    await refused();
    expect(queries()).toEqual([]);
  });

  it("says it from the Searches stone", async () => {
    const { queries } = await phone();
    goTo(0);
    await screen.findByRole("heading", { name: "Searches" });
    const face = document.querySelector<HTMLElement>('[data-place="river"]') as HTMLElement;
    const row = await within(face).findByRole("button", {
      name: /^Open Folders, Not on this device/,
    });
    fireEvent.click(row);
    await refused();
    expect(queries()).toEqual([]);
  });

  it("says it from its command", async () => {
    const { queries } = await phone();
    await command("/folders");
    fireEvent.keyDown(bar(), { key: "Enter" });
    await refused();
    expect(queries()).toEqual([]);
  });
});

describe("the bar where no query is answered", () => {
  it("offers no Cypher: no tab, no question about the graph, no command", async () => {
    const { queries } = await phone();
    unfold();
    await settle();
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual([
      "Best match",
      "Exact words",
      "Meaning",
    ]);
    expect(screen.queryByText("Ask the graph")).toBeNull();
    await command("/");
    expect(screen.queryByRole("option", { name: /cypher/ })).toBeNull();
    expect(screen.getByRole("option", { name: /folders/ })).toBeInTheDocument();
    expect(queries()).toEqual([]);
  });

  it("answers /cypher with a sentence, and searches for nothing", async () => {
    const { asked, queries } = await phone();
    await settle(300);
    const before = asked("graph.search").length;
    await command("/cypher");
    fireEvent.keyDown(bar(), { key: "Enter" });
    await settle(400);
    expect(document.querySelector("[data-command-menu]")).toHaveTextContent(SAID);
    expect(asked("graph.search")).toHaveLength(before);
    expect(queries()).toEqual([]);
    expect(bar()).toBeInTheDocument();
  });

  it("searches for words that begin as a query does", async () => {
    const { asked, queries } = await phone();
    await write("match (harbor)");
    await waitFor(() =>
      expect(asked("graph.search").map(({ input }) => (input as { text: string }).text)).toContain(
        "match (harbor)",
      ),
    );
    expect(bar()).toHaveValue("match (harbor)");
    expect(queries()).toEqual([]);
  });
});

describe("what a phone's map is pressed with", () => {
  it("is a finger: a feature's rows are 44 px high at least", async () => {
    // As wide as an iPhone: a wider stone has rows as high by itself.
    vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(430);
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(800);
    rig();
    const places = placesFixture(0).map((place) =>
      place.id === "messages"
        ? {
            ...place,
            face: {
              ...place.face,
              rows: place.face.rows.map(({ id, title, target }) => ({ id, title, target })),
            },
          }
        : place,
    );
    await opened({ places, shell: PHONE });
    goToFlag("Messages");
    const list = await screen.findByRole("list", { name: "Messages entries" });
    const rows = within(list).getAllByRole("listitem");
    expect(list.closest("[data-lines]")).toHaveAttribute("data-lines", "1");
    expect(Number.parseFloat(rows[0].style.height)).toBeGreaterThanOrEqual(44);
  });

  it("has no window of its own and no conversation beside a file", () => {
    expect(PHONE.openWindow).toBeUndefined();
    expect(PHONE.FileWorkspace).toBeUndefined();
  });
});

describe("what the shell's corner is told", () => {
  it("is the folder one stands on in each drive on the map, and none on All drives", async () => {
    let at: MapCornerProps["at"] = [];
    let drives: readonly string[] = [];
    const Corner = (props: MapCornerProps) => {
      at = props.at;
      drives = props.drives;
      return null;
    };
    expect(PHONE.Corner).toBeDefined();
    rig();
    await opened({ shell: { ...PHONE, Corner } });
    expect(at).toEqual([]);
    await enter("Session records");
    const domains = () => at.map(({ domain }) => domain);
    expect(domains().length).toBeGreaterThan(1);
    const [first, ...others] = domains();
    // A drive that is switched off on the map is not written to from it.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    expect(drives).toContain(first);
    fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: new RegExp(first) }));
    await waitFor(() => expect(domains()).toEqual(others));
    // Nor is anything said of its server.
    expect(drives).not.toContain(first);
  });
});

describe("the keys on the shell's corner", () => {
  it("are the shell's: no arrow travels, and Escape goes on to whoever is around the map", async () => {
    const Corner = () => (
      <div className="journey-corner">
        <button type="button">Corner</button>
      </div>
    );
    rig();
    await opened({ shell: { ...PHONE, Corner } });
    await enter("Session records");
    const corner = screen.getByRole("button", { name: "Corner" });
    act(() => corner.focus());
    fireEvent.keyDown(corner, { key: "ArrowLeft" });
    await settle(200);
    expect(crumbs()).toEqual(["All drives", "Session records"]);
    // Not taken by the map: `false` is what a prevented event answers.
    expect(fireEvent.keyDown(corner, { key: "Escape" })).toBe(true);
    expect(corner).toHaveFocus();
  });
});

describe("a map that something of the shell's covers", () => {
  it("stands still and asks nothing by itself, and goes on after", async () => {
    let cover = (_: boolean) => {};
    const useCovered = () => {
      const [covered, set] = useState(false);
      cover = set;
      return covered;
    };
    const transport = rig();
    await opened({ doc: DOC, shell: { ...PHONE, useCovered } });
    await waitFor(() => expect(flag(3)).toHaveTextContent(/result|new/));
    const ambient = () => document.querySelector(".journey-view")?.getAttribute("data-ambient");
    const before = ambient();
    act(() => cover(true));
    expect(ambient()).not.toBe("running");
    const searched = () =>
      transport.calls.filter(({ operation }) => operation === "graph.search").length;
    const asked = searched();
    // A key that nothing on the screen has the focus for is not the hidden map's.
    expect(fireEvent.keyDown(document.body, { key: "Home" })).toBe(true);
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await settle(200);
    expect(searched()).toBe(asked);
    act(() => cover(false));
    expect(ambient()).toBe(before);
    expect(fireEvent.keyDown(document.body, { key: "Home" })).toBe(false);
  });
});

describe("the menus of a map that is only read", () => {
  const CHANGES =
    /^(New |Add |Rules for agents|Rename|Delete|Move|Leave out|Export|Put back|Set |Edit)|window/;
  const items = () =>
    [...screen.getByRole("menu").querySelectorAll('[role^="menuitem"]')].map(
      (item) => item.textContent ?? "",
    );

  it("have nothing that changes a drive or opens a window, on a stone, on a row and in Options", async () => {
    await phone();
    const stone = document.querySelector<HTMLElement>(
      '[data-place="right"] [data-stone-button]',
    ) as HTMLElement;
    const row = document.querySelector<HTMLElement>(
      '[data-place="river"] [data-row]',
    ) as HTMLElement;
    for (const at of [stone, row]) {
      expect(at).not.toBeNull();
      fireEvent.contextMenu(at);
      await screen.findByRole("menu");
      expect(items().filter((item) => CHANGES.test(item))).toEqual([]);
      expect(items().length).toBeGreaterThan(0);
      fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    }
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    await screen.findByRole("menu");
    expect(items().filter((item) => CHANGES.test(item))).toEqual([]);
  });
});
