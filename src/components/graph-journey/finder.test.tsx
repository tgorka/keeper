/**
 * Chart search & filters beside the river (journey E02 S3) through the real `createCoreClient` over the
 * fixture transport: Ctrl K and the header field, `graph.find` with the filter chips, the empty
 * sentence with Reset, travelling to a result, a collection's virtualised Entries paged by
 * `after`, watch ticks, and the fold rails with Chart's budget (E02-REQ-27 … E02-REQ-30).
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphFindInput, GraphRiverInput } from "@/lib/core/gen/operations";
import type { DesktopVm } from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";
import { findNodes, RIVER_DOMAIN, RIVER_IDS } from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import RiverView from "./river-view";
import { MAX_MOUNTED } from "./virtual-list";

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
const searchPanel = () => screen.getByRole("complementary", { name: "Search & filters" });
const field = () => screen.getByRole("searchbox", { name: "Search tgdrive" });
const finds = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.find").map((c) => c.input as GraphFindInput);
const rivers = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.river").map((c) => c.input as GraphRiverInput);
const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);
const results = () => within(searchPanel()).getByRole("list", { name: "Results" });

async function opened(chart = true) {
  render(<RiverView />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  if (chart) {
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("chart"));
  }
}

async function travel(id: string) {
  fireEvent.click(button(id));
  await waitFor(() => expect(button(id)).toHaveAttribute("aria-current", "location"));
}

async function search(text: string) {
  fireEvent.change(field(), { target: { value: text } });
  await waitFor(() => expect(within(searchPanel()).getByText("Results")).toBeInTheDocument());
}

afterEach(() => {
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("search (E02-REQ-27)", () => {
  it("focuses the field on Ctrl K inside the view, never reaching the shell's palette", async () => {
    rig();
    await opened();
    const palette = vi.fn();
    window.addEventListener("keydown", palette);
    try {
      button(RIVER_IDS.root).focus();
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(document.activeElement).toBe(field());
      expect(palette).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener("keydown", palette);
    }
    // Folded until a word is typed (cold: both panels folded).
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
    expect(screen.getByRole("button", { name: "Unfold search & filters" })).toBeInTheDocument();
  });

  it("finds harbor's eight matches with path, match and date, and narrows with the chips", async () => {
    const t = rig();
    await opened();
    await search("harbor");
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
    expect(finds(t)[finds(t).length - 1]).toEqual({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      text: "harbor",
      limit: 100,
      sort: "title",
    });
    const heading = within(searchPanel()).getByRole("heading", { name: /Results/ });
    expect(heading).toHaveTextContent("Results 8");
    const walk = within(results()).getByRole("button", { name: /Harbor walk/ });
    expect(walk).toHaveTextContent("Harbor walkNotes › Journal › 202618 Dec");
    expect(walk.querySelector("mark")?.textContent).toBe("Harbor");
    // Debounced: one search for the whole word, not one per keystroke.
    expect(finds(t).filter((input) => input.text != null)).toHaveLength(1);

    const chips = within(searchPanel()).getByRole("group", { name: "Filters" });
    fireEvent.click(within(chips).getByRole("button", { name: "Incoming" }));
    fireEvent.click(within(chips).getByRole("button", { name: "High" }));
    const tag = within(chips).getByRole("textbox", { name: "Filter by tag" });
    fireEvent.change(tag, { target: { value: "#harbor" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(1));
    expect(finds(t)[finds(t).length - 1]).toMatchObject({
      text: "harbor",
      incoming: ["okf:links_to"],
      priorities: ["high"],
      tags: ["harbor"],
    });
    expect(within(results()).getByRole("button", { name: /Harbor walk/ })).toBeInTheDocument();

    fireEvent.click(within(searchPanel()).getByRole("button", { name: "Reset" }));
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
  });

  it("says nothing matches, with Reset, keeping the breadcrumb", async () => {
    rig();
    await opened();
    await search("harbor");
    const chips = within(searchPanel()).getByRole("group", { name: "Filters" });
    fireEvent.click(within(chips).getByRole("button", { name: "Low" }));
    await waitFor(() =>
      expect(
        within(searchPanel()).getByText("Nothing in tgdrive matches “harbor” with these filters."),
      ).toBeInTheDocument(),
    );
    expect(crumbs()).toEqual(["tgdrive"]);
    const empty = within(searchPanel())
      .getByText(/Nothing in tgdrive/)
      .closest("div") as HTMLElement;
    fireEvent.click(within(empty).getByRole("button", { name: "Reset" }));
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
  });

  it("travels to a leaf result's collection, selects it and inspects it (E02-REQ-28)", async () => {
    const t = rig();
    await opened();
    await search("harbor lights");
    const hit = await within(searchPanel()).findByRole("button", { name: /Harbor lights/ });
    fireEvent.click(hit);
    await waitFor(() =>
      expect(button(RIVER_IDS.y2026)).toHaveAttribute("aria-current", "location"),
    );
    expect(rivers(t)[rivers(t).length - 1]).toMatchObject({
      focus: RIVER_IDS.y2026,
      layout: "chart",
    });
    // Not among 2026's four rows, yet selected: the breadcrumb ends with it and it is inspected.
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor lights"]);
    const inspector = await screen.findByRole("complementary", { name: "Inspector" });
    await waitFor(() => expect(within(inspector).getByText("Harbor lights")).toBeInTheDocument());
    expect(hit).toHaveAttribute("aria-current", "true");
  });

  it("shows markup in a result's title and path as literal text (INV-12)", async () => {
    const markup = '<img src=x onerror="alert(1)">harbor';
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.find") return undefined;
        const output = findNodes(input as GraphFindInput);
        return {
          ...output,
          groups: output.groups.map((group) => ({
            ...group,
            path: group.path.map((node) => ({ ...node, title: `<a href="x">${node.title}</a>` })),
            hits: group.hits.map((hit) => ({ ...hit, node: { ...hit.node, title: markup } })),
          })),
        };
      },
    });
    await opened();
    await search("harbor");
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
    const titles = [...results().querySelectorAll(".journey-hit-title")].map((t) => t.textContent);
    expect(titles).toEqual(Array(8).fill(markup));
    expect(results().querySelectorAll("mark")).toHaveLength(8);
    expect(searchPanel().querySelector("img")).toBeNull();
    expect(searchPanel().querySelector("a")).toBeNull();
  });

  it("never shows a collection's entries as search results while the words load", async () => {
    rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    fireEvent.click(screen.getByRole("button", { name: "Entries" }));
    await within(searchPanel()).findByRole("list", { name: "2026 entries" });
    fireEvent.change(field(), { target: { value: "harbor" } });
    expect(within(searchPanel()).queryByRole("list", { name: "Results" })).toBeNull();
    expect(within(searchPanel()).queryByText("Winter light")).toBeNull();
    // 0.14.2 E04-REQ-06: defaults to parent = current stone (2026: Harbor walk + Harbor lights).
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(2));
    // Switching Search in to the whole drive shows all 8 matches across tgdrive.
    fireEvent.change(within(searchPanel()).getByRole("combobox", { name: "Search in" }), {
      target: { value: "drive" },
    });
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
  });

  it("travels to a collection result", async () => {
    rig();
    await opened();
    await search("journal");
    fireEvent.click(await within(searchPanel()).findByRole("button", { name: /^Journal/ }));
    await waitFor(() =>
      expect(button(RIVER_IDS.journal)).toHaveAttribute("aria-current", "location"),
    );
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal"]);
  });

  it("searches within the focus collection when Search in names it", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await search("harbor");
    // 0.14.2 E04-REQ-06: defaults to strict parent = current stone (collection: Notes).
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]).toMatchObject({
        text: "harbor",
        collection: RIVER_IDS.notes,
      }),
    );
    // Expanding to subfolders under Notes finds the 6 matches below Notes (excluding Session records & Own media).
    fireEvent.change(within(searchPanel()).getByRole("combobox", { name: "Search in" }), {
      target: { value: "subtree" },
    });
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(6));
  });

  it("waits for the next keystroke when a watch tick arrives", async () => {
    const t = rig();
    await opened();
    await search("harbor");
    await waitFor(() => expect(within(results()).getAllByRole("listitem")).toHaveLength(8));
    const before = finds(t).length;
    act(() => t.emit(["f-harbor-log"]));
    await waitFor(() => expect(rivers(t).length).toBeGreaterThan(1));
    expect(finds(t)).toHaveLength(before);
  });
});

describe("review fixes", () => {
  it("narrows the next search to the new focus after a travel, and reads the drive at the root", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await search("harbor");
    fireEvent.change(within(searchPanel()).getByRole("combobox", { name: "Search in" }), {
      target: { value: "collection" },
    });
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]).toMatchObject({ collection: RIVER_IDS.notes }),
    );
    await travel(RIVER_IDS.journal);
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]).toMatchObject({
        text: "harbor",
        collection: RIVER_IDS.journal,
      }),
    );
    // Back at the root there is no collection to narrow to: the drive.
    fireEvent.click(
      within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByRole("button", {
        name: "tgdrive",
      }),
    );
    await waitFor(() => expect(button(RIVER_IDS.root)).toHaveAttribute("aria-current", "location"));
    await waitFor(() => expect(finds(t)[finds(t).length - 1].collection).toBeUndefined());
    expect(within(searchPanel()).getByRole("combobox", { name: "Search in" })).toHaveValue("drive");
  });

  describe("the search chord follows keeper's chord rules", () => {
    const desktop = (vm: DesktopVm | undefined) =>
      platformStore
        .getState()
        .applySnapshot({ urlForm: "scheme", tablet: false, disclosure: null, desktop: vm });
    afterEach(() => desktop(undefined));

    it("is Ctrl K on a Mac-chord build", async () => {
      rig();
      await opened();
      expect(document.querySelector(".journey-kbd")).toHaveTextContent("Ctrl K");
      expect(document.querySelector(".journey-bottom")).toHaveTextContent("Ctrl KSearch");
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true });
      expect(document.activeElement).not.toBe(field());
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(document.activeElement).toBe(field());
    });

    it("is Alt K on a Linux-chord build, and Ctrl K is not it", async () => {
      desktop({ chord: "linux" } as DesktopVm);
      rig();
      await opened();
      expect(document.querySelector(".journey-kbd")).toHaveTextContent("Alt K");
      expect(document.querySelector(".journey-bottom")).toHaveTextContent("Alt KSearch");
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(document.activeElement).not.toBe(field());
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true });
      expect(document.activeElement).toBe(field());
    });
  });
});

describe("Entries (E02-REQ-29)", () => {
  it("lists 2023's 97 entries virtualised, mounting later rows as it scrolls", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2023);
    fireEvent.click(screen.getByRole("button", { name: "Entries" }));
    const list = await within(searchPanel()).findByRole("list", { name: "2023 entries" });
    expect(finds(t)[finds(t).length - 1]).toEqual({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      collection: RIVER_IDS.y2023,
      limit: 100,
      sort: "order",
    });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    const rows = within(list).getAllByRole("listitem");
    expect(rows.length).toBeLessThanOrEqual(MAX_MOUNTED);
    expect(rows[0]).toHaveAttribute("aria-setsize", "97");
    expect(rows[0]).toHaveAttribute("aria-posinset", "1");
    expect(rows[0]).toHaveTextContent("Night crossing");
    expect(within(searchPanel()).getByRole("heading", { name: /2023 entries/ })).toHaveTextContent(
      "2023 entries 97",
    );

    const scroller = list.parentElement as HTMLElement;
    scroller.scrollTop = 52 * 80;
    fireEvent.scroll(scroller);
    await waitFor(() =>
      expect(within(list).getByText("Entry 90").closest("li")).toHaveAttribute(
        "aria-posinset",
        "90",
      ),
    );
    expect(within(list).queryByText("Night crossing")).toBeNull();
    expect(within(list).getAllByRole("listitem").length).toBeLessThanOrEqual(MAX_MOUNTED);
  });

  it("fetches the next page by `after` as the list nears the end of what is loaded", async () => {
    const t = rig({
      answer: (operation, input) =>
        operation === "graph.find"
          ? findNodes({ ...(input as GraphFindInput), limit: 30 })
          : undefined,
    });
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2023);
    fireEvent.click(screen.getByRole("button", { name: "Entries" }));
    const list = await within(searchPanel()).findByRole("list", { name: "2023 entries" });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    const scroller = list.parentElement as HTMLElement;
    for (const after of ["30", "60", "90"]) {
      scroller.scrollTop = Number(after) * 52;
      fireEvent.scroll(scroller);
      await waitFor(() => expect(finds(t).map((input) => input.after)).toContain(after));
    }
    await waitFor(() => expect(within(list).getByText("Entry 97")).toBeInTheDocument());
    expect(within(list).getByText("Entry 97").closest("li")).toHaveAttribute("aria-posinset", "97");
  });

  it("selects, inspects and refreshes the on-map list without opening a second list", async () => {
    const t = rig();
    await opened(false);
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const list = await screen.findByRole("list", { name: "2026 entries" });
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    expect(within(list).getAllByRole("listitem")[0]).toHaveAttribute("aria-setsize", "32");
    // Picking an entry selects it on the map and inspects it.
    fireEvent.click(within(list).getByRole("link", { name: /Winter light/ }));
    fireEvent.click(screen.getByRole("button", { name: "Unfold inspector" }));
    const row = document.querySelector(`[data-row="${RIVER_IDS.winterLight}"]`);
    expect(row).toHaveAttribute("aria-current", "true");
    await screen.findByRole("complementary", { name: "Inspector" });
    // A watch tick re-reads Entries' first page.
    const before = finds(t).length;
    act(() => t.emit([]));
    await waitFor(() => expect(finds(t).length).toBe(before + 1));
  });
});

describe("fold (E02-REQ-30)", () => {
  it("folds both panels to rails, and Chart asks 16 stones folded, 9 with either open", async () => {
    const t = rig();
    await opened();
    expect(screen.getByRole("button", { name: "Unfold inspector" })).toHaveTextContent("Inspector");
    expect(screen.getByRole("button", { name: "Unfold search & filters" })).toHaveTextContent(
      "Search & filters",
    );
    await waitFor(() =>
      expect(rivers(t)[rivers(t).length - 1]).toMatchObject({ layout: "chart", budget: 16 }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Unfold inspector" }));
    await waitFor(() => expect(rivers(t)[rivers(t).length - 1]).toMatchObject({ budget: 9 }));
    await waitFor(() =>
      expect(document.querySelectorAll('[data-place="chart"]').length).toBeLessThanOrEqual(9),
    );
    fireEvent.click(screen.getByRole("button", { name: "Unfold search & filters" }));
    expect(searchPanel()).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Fold inspector" }));
    // One still open: still 9, no new read.
    const asked = rivers(t).length;
    expect(rivers(t)[asked - 1]).toMatchObject({ budget: 9 });
    fireEvent.click(within(searchPanel()).getByRole("button", { name: "Fold search and filters" }));
    await waitFor(() => expect(rivers(t)[rivers(t).length - 1]).toMatchObject({ budget: 16 }));
    expect(screen.getByRole("button", { name: "Unfold inspector" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Unfold search & filters" })).toBeInTheDocument();
    // The breadcrumb stays through it all (INV-14).
    expect(crumbs()).toEqual(["tgdrive"]);
  });

  it("asks no new frame in Journey when a panel opens", async () => {
    const t = rig();
    await opened(false);
    const asked = rivers(t).length;
    fireEvent.click(screen.getByRole("button", { name: "Unfold inspector" }));
    await screen.findByRole("complementary", { name: "Inspector" });
    expect(rivers(t)).toHaveLength(asked);
  });
});
