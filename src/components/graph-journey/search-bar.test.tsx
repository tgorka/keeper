/**
 * What the bar keeps of what a person wrote, where a query is asked and how that is said, and the
 * bar by the keyboard alone (epic-journey-search, the review of the whole): the query, its chips, a
 * paste, what is under Recent, and a property by its short name.
 */
import { EditorView } from "@codemirror/view";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { Cypher, GraphSearchInput } from "@/lib/core/gen/operations";
import { HOME_DOMAIN, RIVER_DOMAIN, RIVER_DRIVES, TEAM_DOMAIN } from "../../../dev/river-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import { withRangeRects } from "../../test/layout";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const shell: JourneyShell = {
  openWindow: vi.fn().mockResolvedValue("opened"),
  LeafViewer: () => null,
};
let restore = () => {};
beforeEach(() => {
  restore = withRangeRects();
  const held = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => held.get(key) ?? null,
    setItem: (key: string, value: string) => void held.set(key, value),
  });
});
afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

async function opened(options: RiverTransportOptions = {}) {
  const transport = riverTransport({ domains: [...RIVER_DRIVES], ...options });
  growSearch();
  resetCoreClientForTest(createCoreClient(transport));
  render(<RiverView shell={shell} />);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
  return transport;
}
type Transport = Awaited<ReturnType<typeof opened>>;

const search = () => document.querySelector<HTMLElement>(".journey-search") as HTMLElement;
const bar = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "Search every drive" });
const type = (text: string) => fireEvent.change(bar(), { target: { value: text } });
const tab = (name: string) => fireEvent.click(screen.getByRole("tab", { name }));
const stone = () => document.querySelector<HTMLElement>('[data-stone="journey-search"]');
const chip = (name: string | RegExp) =>
  within(screen.getByRole("group", { name: "Where to search" })).getByRole("button", { name });
const chips = () =>
  within(screen.getByRole("group", { name: "Where to search" }))
    .getAllByRole("button")
    .map((one) => [one.lastChild?.textContent, one.getAttribute("aria-pressed")]);
const editor = () => screen.findByRole("combobox", { name: "Cypher query" });
const viewOf = (el: HTMLElement) => EditorView.findFromDOM(el) as EditorView;
const said = (el: HTMLElement) => viewOf(el).state.doc.toString();
const write = (el: HTMLElement, text: string) =>
  act(() => {
    const view = viewOf(el);
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: text },
      selection: { anchor: text.length },
      userEvent: "input.type",
    });
  });
const run = (el: HTMLElement) =>
  fireEvent.keyDown(el, { key: "Enter", ctrlKey: true, keyCode: 13 });
/** A query's answer stands, and the bar is folded for it: that is a moment later. */
const stands = async () => {
  await waitFor(() => expect(stone()).not.toBeNull());
  await waitFor(() => expect(search()).toHaveAttribute("data-state", "answer"));
};
const leave = () =>
  fireEvent.keyDown(document.activeElement as Element, { key: "Escape", keyCode: 27 });
/** Open the bar on its Cypher tab. */
async function cypher() {
  fireEvent.click(document.querySelector(".journey-search-field") as HTMLElement);
  if (screen.queryByRole("tab", { name: "Cypher", selected: true }) === null) tab("Cypher");
  return editor();
}
const recent = () =>
  within(screen.getByRole("region", { name: "Recent" }))
    .queryAllByRole("button")
    .map((one) => [...one.children].map((part) => part.textContent));

const QUERY = "MATCH (f:File) WHERE f.status = 'draft' RETURN f, f.author";
const rowsOf = (input: unknown, rows = 0) => ({
  ok: true,
  domain: (input as Cypher).target.domain,
  revision: "0",
  columns: ["n"],
  rows: Array.from({ length: rows }, (_, n) => [
    { kind: "number" as const, text: `${n}`, value: n, nodes: [], relations: [] },
  ]),
  truncated: false,
  elapsed_ms: 1,
  problem: null,
});
const isRun = (operation: string, input: unknown) =>
  operation === "graph.cypher" && (input as Cypher).check !== true;
const nothing = (operation: string, input: unknown) =>
  isRun(operation, input) ? rowsOf(input) : undefined;
const runs = (t: Transport) =>
  t.calls.filter((one) => isRun(one.operation, one.input)).map((one) => one.input as Cypher);

describe("a query somebody wrote is not lost", () => {
  it("is still in Cypher after the words took the person to a folder", async () => {
    await opened();
    write(await cypher(), QUERY);
    tab("Best match");
    type("Boat");
    await waitFor(() => expect(stone()).not.toBeNull());
    fireEvent.click(document.querySelector('[data-row="n-search-boat"]') as HTMLElement);
    await waitFor(() => expect(stone()).toBeNull());
    expect(said(await cypher())).toBe(QUERY);
  });

  it("is still there when it found nothing and Escape puts the answer out, and under Recent", async () => {
    await opened({ answer: nothing });
    const query = await cypher();
    write(query, QUERY);
    run(query);
    await stands();
    leave();
    await waitFor(() => expect(stone()).toBeNull());
    fireEvent.click(document.querySelector(".journey-search-field") as HTMLElement);
    expect(recent()).toEqual([[QUERY, "0 rows"]]);
    expect(said(await cypher())).toBe(QUERY);
  });

  it("is still there with a mistake in it after two Escapes, and not under Recent", async () => {
    const wrong = "MATCH (f:File) RETURN f.colour, f";
    await opened();
    const query = await cypher();
    write(query, wrong);
    run(query);
    await screen.findByRole("alert");
    leave();
    leave();
    expect(search()).toHaveAttribute("data-state", "folded");
    fireEvent.click(document.querySelector(".journey-search-field") as HTMLElement);
    expect(recent()).toEqual([]);
    expect(said(await cypher())).toBe(wrong);
  });

  it("is still there when the River is closed and opened again", async () => {
    await opened();
    write(await cypher(), QUERY);
    cleanup();
    await opened();
    const query = await cypher();
    expect(said(query)).toBe(QUERY);
    fireEvent.click(screen.getByRole("button", { name: "Empty the query" }));
    cleanup();
    await opened();
    expect(said(await cypher())).toBe("");
  });

  it("is dropped by × in the panel alone, which stays there and can be undone", async () => {
    await opened();
    write(await cypher(), QUERY);
    fireEvent.click(screen.getByRole("button", { name: "Empty the query" }));
    const query = await editor();
    expect(said(query)).toBe("");
    expect(query).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Cypher" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(screen.getByRole("button", { name: "Put back what you wrote" }));
    expect(said(query)).toBe(QUERY);
    expect(query).toHaveFocus();
    expect(screen.queryByRole("button", { name: "Put back what you wrote" })).toBeNull();
    // Left empty, it is gone: that is what was asked.
    fireEvent.click(screen.getByRole("button", { name: "Empty the query" }));
    leave();
    expect(said(await cypher())).toBe("");
    expect(screen.queryByRole("button", { name: "Put back what you wrote" })).toBeNull();
  });

  it("can be put back when a question, another query or a start again took its place", async () => {
    await opened();
    write(await cypher(), QUERY);
    fireEvent.click(await screen.findByRole("button", { name: "Folders holding the most files" }));
    const query = await editor();
    expect(said(query)).toMatch(/count\(file\)/);
    fireEvent.click(screen.getByRole("button", { name: "Put back what you wrote" }));
    expect(said(query)).toBe(QUERY);
    // What stood there may have been worked on: it can come back as well.
    fireEvent.click(screen.getByRole("button", { name: "Put back what you wrote" }));
    expect(said(query)).toMatch(/count\(file\)/);
    fireEvent.click(screen.getByRole("button", { name: "Put back what you wrote" }));
    fireEvent.click(screen.getByRole("button", { name: "Start again here" }));
    expect(said(query)).toBe("");
    fireEvent.click(screen.getByRole("button", { name: "Put back what you wrote" }));
    expect(said(query)).toBe(QUERY);
    // And the bar's own questions, before a word is typed.
    tab("Best match");
    const four = within(screen.getByRole("region", { name: "Ask the graph" }));
    fireEvent.click(await four.findByRole("button", { name: "Folders holding the most files" }));
    const asked = await editor();
    expect(said(asked)).toMatch(/count\(file\)/);
    run(asked);
    await stands();
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Put back what you wrote" }));
    expect(said(await editor())).toBe(QUERY);
  });
});

describe("a paste in the bar", () => {
  const paste = (field: HTMLInputElement, text: string) =>
    !fireEvent.paste(field, { clipboardData: { getData: () => text, types: ["text/plain"] } });

  it("is a query whole when it begins as one", async () => {
    await opened();
    fireEvent.click(bar());
    const where = Array.from({ length: 40 }, (_, n) => `  f.name <> 'draft ${n}'`).join(" AND\n");
    const pasted = `// the drafts\nmatch (f:File) // all of them\nWHERE\n${where}\nRETURN f`;
    expect(pasted.length).toBeGreaterThan(512);
    expect(paste(bar(), pasted.replace(/\n/g, "\r\n"))).toBe(true);
    const query = await editor();
    expect(said(query)).toBe(pasted);
    expect(query).toHaveFocus();
    // It may be words after all: they are on one line, and no more than are taken.
    fireEvent.click(screen.getByRole("button", { name: "Search for these words instead" }));
    expect(bar().value).toMatch(/^\/\/ the drafts match \(f:File\)/);
    expect(bar().value).toHaveLength(512);
  });

  it("is words when it does not, and says when they are too many", async () => {
    await opened();
    fireEvent.click(bar());
    expect(paste(bar(), "harbor berth")).toBe(false);
    expect(paste(bar(), "harbor ".repeat(100))).toBe(false);
    expect(screen.getByText(/^The first 512 letters are searched for/)).toBeInTheDocument();
  });
});

describe("a clause typed in the bar", () => {
  it("is written large in the panel, and as it was typed when it is given back", async () => {
    await opened();
    fireEvent.click(bar());
    type("match ");
    const query = await editor();
    expect(said(query)).toBe("MATCH ");
    write(query, "MATCH the berth");
    fireEvent.click(screen.getByRole("button", { name: "Search for these words instead" }));
    expect(bar()).toHaveValue("match the berth");
  });
});

describe("where a query is asked", () => {
  const [TG, NEURA, HOME] = [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN].map(({ domain }) => domain);

  it("is on its tab as the words have it, and is one row of chips for both", async () => {
    const t = await opened({
      answer: (operation, input) => (isRun(operation, input) ? rowsOf(input, 2) : undefined),
    });
    fireEvent.click(bar());
    fireEvent.click(chip("Files"));
    fireEvent.click(chip(HOME));
    const query = await cypher();
    // What it looks for a query says itself.
    expect(chips()).toEqual([
      [TG, "true"],
      [NEURA, "true"],
      [HOME, "false"],
    ]);
    write(query, "MATCH (f:File) RETURN f.pages");
    run(query);
    await stands();
    expect(new Set(runs(t).map(({ target }) => target.domain))).toEqual(new Set([TG, NEURA]));
    // Per-drive `graph.vocabulary` is cached on `Atlas`, so toggling drive chips and switching to
    // Cypher reuses the cached vocabularies without re-querying any drive.
    const vocabDomains = t.calls
      .filter(({ operation }) => operation === "graph.vocabulary")
      .map(({ input }) => (input as { target: { domain: string } }).target.domain);
    expect(vocabDomains).toEqual([TG, NEURA, HOME]);
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    await editor();
    tab("Best match");
    expect(chip("Files")).toHaveAttribute("aria-pressed", "true");
    expect(chip(HOME)).toHaveAttribute("aria-pressed", "false");
  });

  it("says in the panel that it is narrowed to a folder, and is everywhere for the next search", async () => {
    await opened();
    const query = await cypher();
    write(query, "MATCH (f:File) RETURN f, f.path");
    run(query);
    const bank = await waitFor(() => {
      const one = document.querySelector<HTMLElement>('[data-place="right"] [data-stone-button]');
      if (one === null) throw new Error("no bank");
      return one;
    });
    fireEvent.click(bank);
    await screen.findByRole("button", { name: /^Only under/ });
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    await editor();
    expect(within(search()).getByRole("button", { name: /^Only under/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    leave();
    leave();
    await waitFor(() => expect(stone()).toBeNull());
    await cypher();
    expect(within(search()).queryByRole("button", { name: /^Only under/ })).toBeNull();
  });

  it("tells a name that is elsewhere from one that is nowhere, and searches everywhere", async () => {
    const sprints = "MATCH (f:File) WHERE f.sprint IS NOT NULL RETURN f, f.sprint";
    const t = await opened();
    const query = await cypher();
    fireEvent.click(chip(NEURA));
    write(query, sprints);
    expect(await screen.findByText(`Not in ${TG} and ${HOME}.`)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Search everywhere" }));
    await stands();
    expect(runs(t).map(({ target }) => target.domain)).toEqual(RIVER_DRIVES.map((d) => d.domain));
    // Nowhere on the map, it is a mistake wherever it is asked.
    fireEvent.click(screen.getByRole("button", { name: /^Change the query/ }));
    const again = await editor();
    fireEvent.click(chip(NEURA));
    write(again, "MATCH (f:File) RETURN f.colour, f");
    expect(await screen.findByText(/^No property of a node is called/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Search everywhere" })).toBeNull();
  });

  it("offers a name's titles from there alone", async () => {
    const t = await opened();
    const query = await cypher();
    fireEvent.click(chip(TG));
    fireEvent.click(chip(HOME));
    fireEvent.click(await screen.findByRole("button", { name: "Files linked from a note" }));
    await waitFor(() => expect(said(query)).toMatch(/a note/));
    const from = t.calls.length;
    act(() => {
      const view = viewOf(query);
      view.dispatch({ ...view.state.replaceSelection("Off"), userEvent: "input.type" });
    });
    await waitFor(() =>
      expect(t.calls.slice(from).some(({ operation }) => operation === "graph.search")).toBe(true),
    );
    const asked = t.calls.slice(from).filter(({ operation }) => operation === "graph.search");
    expect(asked.map(({ input }) => (input as GraphSearchInput).target.domain)).toEqual([NEURA]);
  });
});

describe("a query while another runs", () => {
  it("takes its place, and the same one is not asked twice", async () => {
    let free = () => {};
    const slow = new Promise<void>((done) => {
      free = done;
    });
    const t = await opened({
      answer: (operation, input) =>
        isRun(operation, input) ? slow.then(() => rowsOf(input)) : undefined,
    });
    const query = await cypher();
    write(query, "MATCH (f:Folder) RETURN f");
    run(query);
    await screen.findByText("Running…");
    run(query);
    write(query, "MATCH (f:Folder) RETURN f LIMIT 5");
    expect(screen.queryByText("Running…")).toBeNull();
    run(query);
    await act(async () => {
      free();
      await slow;
    });
    await stands();
    expect(new Set(runs(t).map(({ query }) => query))).toEqual(
      new Set(["MATCH (f:Folder) RETURN f", "MATCH (f:Folder) RETURN f LIMIT 5"]),
    );
    expect(runs(t)).toHaveLength(6);
  });
});

describe("with the keyboard alone", () => {
  it("goes from the Cypher tab on into the bar, in the order things are seen", async () => {
    await opened();
    fireEvent.click(bar());
    const on = screen.getByRole("tab", { name: "Best match" });
    act(() => on.focus());
    for (let n = 0; n < 3; n += 1) {
      fireEvent.keyDown(document.activeElement as Element, { key: "ArrowRight" });
    }
    const query = await editor();
    await screen.findByRole("button", { name: "Folders holding the most files" });
    const cypher = screen.getByRole("tab", { name: "Cypher" });
    expect(cypher).toHaveFocus();
    // Tab goes in the document's order: the query, the tabs, where it is asked, the help.
    const panel = screen.getByRole("tabpanel", { name: "Cypher" });
    expect(cypher).toHaveAttribute("aria-controls", panel.id);
    const stops = [
      query,
      cypher,
      chip(RIVER_DOMAIN.domain),
      screen.getByRole("button", { name: "Folders holding the most files" }),
    ];
    for (const [at, one] of stops.slice(1).entries()) {
      const after = stops[at].compareDocumentPosition(one) & Node.DOCUMENT_POSITION_FOLLOWING;
      expect(after).not.toBe(0);
    }
    expect(panel).toContainElement(stops[2]);
    expect(panel).toContainElement(stops[3]);
    // Enter on the tab goes to the query it opened.
    fireEvent.click(cypher);
    expect(query).toHaveFocus();
  });
});

describe("a property by its short name", () => {
  const field = () => screen.getByRole("textbox", { name: "Only with a property" });
  const add = (text: string) => {
    fireEvent.change(field(), { target: { value: text } });
    fireEvent.keyDown(field(), { key: "Enter" });
  };

  it("is the one the drives have, and what is not taken stays to be put right", async () => {
    const t = await opened();
    fireEvent.click(bar());
    type("harbor");
    add("status=final");
    await waitFor(() => expect(chip(/^okf:status=final/)).toHaveAttribute("aria-pressed", "true"));
    expect(field()).toHaveValue("");
    await waitFor(() =>
      expect(
        t.calls
          .filter(({ operation }) => operation === "graph.search")
          .map(({ input }) => (input as GraphSearchInput).properties)
          .slice(-1),
      ).toEqual([["okf:status=final"]]),
    );
    add("source=scan");
    expect(await screen.findByText(/^“source” could be/)).toHaveTextContent(
      "“source” could be “okf:source” or “mail:source”: write the one you mean.",
    );
    expect(field()).toHaveValue("source=scan");
    add("final");
    expect(screen.getByText("Write a property filter as key=value.")).toBeInTheDocument();
    expect(field()).toHaveValue("final");
    add("mail:source=inbox");
    expect(chip(/^mail:source=inbox/)).toBeInTheDocument();
  });
});

describe("what a search is limited to", () => {
  it("is named under Recent, and in the folded bar before a word", async () => {
    await opened();
    fireEvent.click(bar());
    type("harbor");
    await waitFor(() => expect(stone()).not.toBeNull());
    leave();
    fireEvent.click(bar());
    fireEvent.click(chip("Files"));
    fireEvent.click(chip("High"));
    await waitFor(() => expect(within(stone() as HTMLElement).getByText(/^2 in/)).toBeVisible());
    leave();
    leave();
    fireEvent.click(bar());
    expect(recent().map((one) => one.slice(0, -1))).toEqual([
      ["harbor", "Files, High"],
      ["harbor"],
    ]);
    fireEvent.click(chip("Files"));
    fireEvent.click(chip(TEAM_DOMAIN.domain));
    leave();
    expect(search()).toHaveAttribute("data-state", "folded");
    const { domain } = RIVER_DOMAIN;
    expect(bar()).toHaveAttribute(
      "placeholder",
      `Search only in ${domain} and ${HOME_DOMAIN.domain}, Files`,
    );
    fireEvent.click(within(search()).getByRole("button", { name: "Clear search" }));
    expect(bar()).toHaveAttribute("placeholder", "Search every drive");
  });
});
