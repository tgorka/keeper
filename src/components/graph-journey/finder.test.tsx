/**
 * The filter and the entries of the current stone (journey E02 S3) through the real
 * `createCoreClient` over the fixture transport: its own field, `graph.find` with the filter chips
 * and the scope, the empty sentence, travelling to a result, a collection's virtualised entries paged by
 * `after`, and watch ticks (E02-REQ-27 … E02-REQ-29).
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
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
import { FACE_FILTER } from "./pressed";
import RiverView from "./river-view";
import { MAX_MOUNTED } from "./virtual-list";

beforeAll(() => FACE_FILTER.load());

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
const filterBar = () => screen.getByTestId("journey-map-filter");
/** The current stone's own filter field, its filter opened first when it is closed. */
const field = () => {
  const toggle = document.querySelector<HTMLElement>('[data-filter-toggle][aria-expanded="false"]');
  if (toggle !== null) fireEvent.click(toggle);
  return screen.getByRole("textbox", { name: /^Filter (?!by )/ });
};
/** The search bar at the top: another search (`search.test.tsx`). */
const bar = () => screen.getByRole("searchbox");
const finds = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.find").map((c) => c.input as GraphFindInput);
const rivers = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.river").map((c) => c.input as GraphRiverInput);
const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);
const results = () => screen.getByRole("list", { name: /filter results$/ });
const rows = () => within(results()).getAllByRole("listitem");

async function opened() {
  render(<RiverView />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
}

async function travel(id: string) {
  fireEvent.click(button(id));
  await waitFor(() => expect(button(id)).toHaveAttribute("aria-current", "location"));
}

async function search(text: string) {
  fireEvent.change(field(), { target: { value: text } });
  await waitFor(() => expect(results()).toBeInTheDocument());
}

/** The scope pill walks this stone, what is under it, the drive. */
const widen = (from: string) =>
  fireEvent.click(within(filterBar()).getByRole("button", { name: from }));

afterEach(() => {
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("the stone's filter (E02-REQ-27, E05-REQ-03)", () => {
  it("focuses its own field when it opens, and leaves the chord to the bar", async () => {
    rig();
    await opened();
    const palette = vi.fn();
    window.addEventListener("keydown", palette);
    try {
      button(RIVER_IDS.root).focus();
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(bar()).toHaveFocus();
      // Never the shell's palette, and never the stone's filter.
      expect(palette).not.toHaveBeenCalled();
      expect(screen.queryByTestId("journey-map-filter")).toBeNull();
    } finally {
      window.removeEventListener("keydown", palette);
    }
    fireEvent.click(screen.getByRole("button", { name: "Filter in tgdrive" }));
    expect(screen.getByRole("textbox", { name: "Filter tgdrive" })).toHaveFocus();
    expect(filterBar()).toBeInTheDocument();
    expect(bar()).toHaveValue("");
  });

  it("finds harbor's eight matches with path, match and date, and narrows with the chips", async () => {
    const t = rig();
    await opened();
    await search("harbor");
    await waitFor(() => expect(rows()).toHaveLength(8));
    expect(finds(t)[finds(t).length - 1]).toEqual({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      text: "harbor",
      limit: 100,
      sort: "updated",
    });
    expect(
      [...(screen.getByRole("combobox", { name: "Sort files" }) as HTMLSelectElement).options].map(
        (option) => option.text,
      ),
    ).toEqual(["Updated", "Date", "Title"]);
    expect(screen.getByText("8 matches")).toBeInTheDocument();
    const walk = within(results()).getByRole("link", { name: /Harbor walk/ });
    expect(walk).toHaveTextContent("Harbor walk");
    expect(walk.querySelector(".journey-face-subpath")).toHaveTextContent("Notes › Journal › 2026");
    expect(walk.querySelector("time")).toHaveTextContent("18 Dec");
    expect(walk.querySelector("mark")?.textContent).toBe("Harbor");
    // Debounced: one search for the whole word, not one per keystroke.
    expect(finds(t).filter((input) => input.text != null)).toHaveLength(1);

    const chips = within(filterBar()).getByRole("group", { name: "Filters" });
    fireEvent.click(within(chips).getByRole("button", { name: "Incoming" }));
    fireEvent.click(within(chips).getByRole("button", { name: "High" }));
    const tag = within(chips).getByRole("combobox", { name: "Filter by tag" });
    fireEvent.change(tag, { target: { value: "#harbor" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(finds(t)[finds(t).length - 1]).toMatchObject({
      text: "harbor",
      incoming: ["okf:links_to"],
      priorities: ["high"],
      tags: ["harbor"],
    });
    expect(within(results()).getByRole("link", { name: /Harbor walk/ })).toBeInTheDocument();
  });

  it("says nothing matches, keeping the breadcrumb, and one press clears it all", async () => {
    rig();
    await opened();
    await search("harbor");
    fireEvent.click(within(filterBar()).getByRole("button", { name: "Low" }));
    expect(await screen.findByText("Nothing matches this filter.")).toBeInTheDocument();
    expect(crumbs()).toEqual(["tgdrive"]);
    fireEvent.click(within(filterBar()).getByRole("button", { name: "Clear filter" }));
    expect(await screen.findByRole("list", { name: "tgdrive entries" })).toBeInTheDocument();
    expect(field()).toHaveValue("");
  });

  it("travels from a leaf result to its collection and selects it (E02-REQ-28)", async () => {
    const t = rig();
    await opened();
    await search("harbor lights");
    // A file is selected where it is found; its folder is one step from there.
    const hit = await within(results()).findByRole("link", { name: /Harbor lights/ });
    fireEvent.click(hit);
    expect(hit).toHaveAttribute("aria-current", "true");
    expect(button(RIVER_IDS.root)).toHaveAttribute("aria-current", "location");
    expect(rivers(t)[rivers(t).length - 1].focus).toBeNull();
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
    await waitFor(() => expect(rows()).toHaveLength(8));
    const titles = [...results().querySelectorAll(".journey-face-name")].map((t) => t.textContent);
    expect(titles).toEqual(Array(8).fill(markup));
    expect(results().querySelectorAll("mark")).toHaveLength(8);
    expect(results().querySelector("img")).toBeNull();
    expect(results().querySelector("a")).toBeNull();
  });

  it("never shows a collection's entries as search results while the words load", async () => {
    rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.change(field(), { target: { value: "harbor" } });
    expect(screen.queryByRole("list", { name: /filter results$/ })).toBeNull();
    expect(screen.queryByText("Winter light")).toBeNull();
    // 0.14.2 E04-REQ-06: defaults to parent = current stone (2026: Harbor walk + Harbor lights).
    await waitFor(() => expect(rows()).toHaveLength(2));
    // Widening it to the whole drive shows all 8 matches across tgdrive.
    widen("In 2026");
    widen("Under 2026");
    await waitFor(() => expect(rows()).toHaveLength(8));
  });

  it("travels to a collection result", async () => {
    rig();
    await opened();
    await search("journal");
    fireEvent.click(await within(results()).findByRole("link", { name: /^Journal/ }));
    await waitFor(() =>
      expect(button(RIVER_IDS.journal)).toHaveAttribute("aria-current", "location"),
    );
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal"]);
  });

  it("searches the current stone, and what is under it when asked", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    fireEvent.change(field(), { target: { value: "harbor" } });
    // 0.14.2 E04-REQ-06: defaults to strict parent = current stone (collection: Notes).
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]).toMatchObject({
        text: "harbor",
        collection: RIVER_IDS.notes,
      }),
    );
    // Expanding to subfolders under Notes finds the 6 matches below Notes (excluding Session records & Own media).
    widen("In Notes");
    await waitFor(() => expect(rows()).toHaveLength(6));
  });

  it("waits for the next keystroke when a watch tick arrives", async () => {
    const t = rig();
    await opened();
    await search("harbor");
    await waitFor(() => expect(rows()).toHaveLength(8));
    const searches = () => finds(t).filter((input) => input.text != null).length;
    const before = searches();
    act(() => t.emit(["f-harbor-log"]));
    await waitFor(() => expect(rivers(t).length).toBeGreaterThan(1));
    expect(searches()).toBe(before);
  });
});

describe("review fixes", () => {
  it("narrows the next search to the new focus after a travel, and reads the drive at the root", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    fireEvent.change(field(), { target: { value: "harbor" } });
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
    expect(within(filterBar()).getByRole("button", { name: "tgdrive" })).toBeInTheDocument();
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
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true });
      expect(bar()).not.toHaveFocus();
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(bar()).toHaveFocus();
    });

    it("is Alt K on a Linux-chord build, and Ctrl K is not it", async () => {
      desktop({ chord: "linux" } as DesktopVm);
      rig();
      await opened();
      expect(document.querySelector(".journey-kbd")).toHaveTextContent("Alt K");
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", ctrlKey: true });
      expect(bar()).not.toHaveFocus();
      fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true });
      expect(bar()).toHaveFocus();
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
    const list = await screen.findByRole("list", { name: "2023 entries" });
    expect(finds(t)[finds(t).length - 1]).toEqual({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      collection: RIVER_IDS.y2023,
      direct: true,
      limit: 100,
    });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    const entries = within(list).getAllByRole("listitem");
    expect(entries.length).toBeLessThanOrEqual(MAX_MOUNTED);
    expect(entries[0]).toHaveAttribute("aria-setsize", "97");
    expect(entries[0]).toHaveAttribute("aria-posinset", "1");
    expect(entries[0]).toHaveTextContent("Night crossing");
    expect(screen.getByText("97 files")).toBeInTheDocument();

    const scroller = list.parentElement as HTMLElement;
    scroller.scrollTop = Number.parseFloat(entries[0].style.height) * 80;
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

  it("defaults to updated and keeps the sort picked here across priority edits", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.agents);
    const sort = () => screen.getByRole("combobox", { name: "Sort files" });
    expect(sort()).toHaveValue("updated");
    expect([...(sort() as HTMLSelectElement).options].map((option) => option.text)).toEqual([
      "Updated",
      "Date",
      "Title",
      "Order",
    ]);
    fireEvent.change(sort(), { target: { value: "date" } });
    await act(async () => {
      await t.call("graph.edit", {
        target: RIVER_DOMAIN,
        edit: { kind: "set_priority", node_id: "n-templates", priority: "high" },
      });
      t.accept();
    });
    const stone = () =>
      document.querySelector<HTMLElement>(`[data-stone="${RIVER_IDS.agents}"]`)?.dataset;
    await waitFor(() => expect(stone()?.viewSort).toBe("updated"));
    expect(sort()).toHaveValue("date");
    expect(finds(t)[finds(t).length - 1]).toMatchObject({ sort: "date" });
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
    const list = await screen.findByRole("list", { name: "2023 entries" });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    const scroller = list.parentElement as HTMLElement;
    const pitch = Number.parseFloat(within(list).getAllByRole("listitem")[0].style.height);
    // One height at any width of the stone: a wider one never shows fewer rows.
    expect(pitch).toBe(34);
    for (const after of ["30", "60", "90"]) {
      scroller.scrollTop = Number(after) * pitch;
      fireEvent.scroll(scroller);
      await waitFor(() => expect(finds(t).map((input) => input.after)).toContain(after));
    }
    await waitFor(() => expect(within(list).getByText("Entry 97")).toBeInTheDocument());
    expect(within(list).getByText("Entry 97").closest("li")).toHaveAttribute("aria-posinset", "97");
  });

  it("selects and refreshes the on-map list", async () => {
    const t = rig();
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const list = await screen.findByRole("list", { name: "2026 entries" });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    expect(within(list).getAllByRole("listitem")[0]).toHaveAttribute("aria-setsize", "32");
    // Picking an entry selects it on the map.
    fireEvent.click(within(list).getByRole("link", { name: /Winter light/ }));
    const row = document.querySelector(`[data-row="${RIVER_IDS.winterLight}"]`);
    expect(row).toHaveAttribute("aria-current", "true");
    // A watch tick re-reads Entries' first page.
    const before = finds(t).length;
    act(() => t.emit([]));
    await waitFor(() => expect(finds(t).length).toBe(before + 1));
  });
});
